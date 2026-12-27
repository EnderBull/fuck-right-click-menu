//! No real registry or SendTo access. Use the same scanner & MCP dispatcher as the GUI.
use frcm_core::{
    guard::{self, Policy},
    RegistryHive::{Hkcr, Hkcu, Hklm},
    *,
};
use serde_json::{json, Value};
const KEY: &str = r"*\shell\SyncMenu";
const ID: &str = "classic_shell:file:syncmenu";
const BLOCK: &str = r"Software\Microsoft\Windows\CurrentVersion\Shell Extensions\Blocked";
const CLS: &str = "{00000001-0222-3333-4444-000000000001}";
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

#[derive(Default)]
struct Lab {
    r: MemoryRegistry,
    s: MemorySnapshotStore,
    env: MemoryEnv,
}
impl Lab {
    fn new() -> Self {
        let mut lab = Self::default();
        lab.r.set_string(
            Hkcr,
            &format!(r"{KEY}\command"),
            "",
            r#""C:\Apps\Sync.exe" "%1""#,
        );
        lab.env.add_existing_path(r"C:\Apps\Sync.exe");
        lab.r.live_env = lab.env.clone();
        lab
    }
    fn report(&self) -> ScanReport {
        ContextMenuScanner::new(&self.r, &self.env).scan_all()
    }
    fn first(&self) -> MenuEntry {
        self.report().entries.remove(0)
    }
    fn disable(&mut self) -> String {
        let e = self.first();
        MutationEngine::new(&mut self.r, &mut self.s)
            .disable_entry(&e)
            .unwrap()
            .snapshot_id
    }
    fn arm(&mut self, p: Policy) {
        self.disable();
        let report = self.report();
        guard::set(&self.r, &mut self.s, &report, &report.entries[0].id, p).unwrap()
    }
    fn resurrect(&mut self) {
        self.r.delete_value(Hkcr, KEY, "LegacyDisable").unwrap()
    }
    fn check(&mut self, t: u64) -> guard::Check {
        let report = self.report();
        guard::check(&mut self.r, &mut self.s, &report, t).unwrap()
    }
    fn mcp(&mut self, name: &str, args: Value) -> Value {
        let req = json!({"id":1,"jsonrpc":"2.0","method":"tools/call","params":{"name":name,"arguments":args}});
        mcp::dispatch(
            &req,
            &mut self.r,
            &self.env,
            &mut self.s,
            &mut MemorySendToStore::default(),
            None,
            mcp::Access::Standard,
        )
        .response
        .unwrap()["result"]
            .clone()
    }
}

#[test]
fn shared_properties_is_protected_for_ui_and_mcp() {
    let mut lab = Lab::default();
    let key = r"AllFilesystemObjects\shell\ModernProperties";
    lab.r
        .set_string(Hkcr, &format!(r"{key}\command"), "", r"C:\Apps\example.exe");
    lab.r.set_string(Hkcr, key, "ProgrammaticAccessOnly", "");
    lab.env.add_existing_path(r"C:\Apps\example.exe");
    let entry = lab.first();
    assert_eq!(entry.protection, ProtectionLevel::SystemCritical);
    for (tool, args) in [
        ("toggle_context_menu", json!({"id":entry.id,"enabled":true})),
        ("set_guard_rule", json!({"id":entry.id,"policy":"auto"})),
    ] {
        assert_eq!(lab.mcp(tool, args)["isError"], true);
    }
    assert!(lab.s.records.is_empty() && lab.s.guard.rules.is_empty());
}

#[test]
fn automatic_requires_rule_snapshot_and_exact_identity() {
    let mut lab = Lab::new();
    lab.disable();
    lab.resurrect();
    assert_eq!(lab.check(10).disabled, 0);
    lab.arm(Policy::Auto);
    lab.resurrect();
    let n = lab.s.records.len();
    let check = lab.check(12);
    assert_eq!(check.disabled, 1);
    assert_eq!(lab.s.records.len(), n + 1);
    assert_eq!(lab.s.reg_scripts.len(), n + 1);
    assert!(lab.s.load(&check.snapshots[0]).unwrap().expected.is_some());
    assert!(!lab.first().status.is_enabled());
    lab.resurrect();
    assert_eq!(lab.check(105).disabled, 0);
    assert_eq!(lab.s.guard.rules[0].state, "cooldown");
    assert_eq!(lab.check(2).disabled, 0);
    assert_eq!(lab.check(312).disabled, 1);
    assert_eq!(lab.s.guard.rules[0].count, 2);
}
#[test]
fn source_change_and_failed_manual_restore_do_not_lower_protection() {
    let mut lab = Lab::new();
    lab.arm(Policy::Auto);
    let entry = lab.first();
    let before = lab.s.guard.clone();
    lab.s.fail_on_save = true;
    assert!(MutationEngine::new(&mut lab.r, &mut lab.s)
        .enable_entry(&entry)
        .is_err());
    assert_eq!(lab.s.guard, before);
    lab.s.fail_on_save = false;
    lab.resurrect();
    let path = format!(r"Software\Classes\{KEY}");
    lab.r.add_key(Hklm, &path);
    assert_eq!(lab.check(50).disabled, 0);
    assert_eq!(lab.s.guard.rules[0].state, "review");
    assert!(!lab.r.value_exists(Hklm, &path, "LegacyDisable"));
}

#[test]
fn preset_never_guesses_file_type_for_the_same_verb() {
    let mut lab = Lab::new();
    lab.disable();
    let mut report = lab.report();
    let wildcard = export_preset(&report, "0.2.0");
    report.entries[0].id = r"classic_shell:file:assoc:systemfileassociations\.png:syncmenu".into();
    let image = export_preset(&report, "0.2.0");
    assert_eq!(wildcard.disabled_rules.len(), 1);
    report.entries[0].status = ItemStatus::Enabled;
    assert_eq!(
        preview_preset_import(&wildcard, &report).to_disable.len(),
        0
    );
    assert_eq!(preview_preset_import(&image, &report).to_disable.len(), 1);
    report.entries[0].id = ID.into();
    assert_eq!(preview_preset_import(&image, &report).to_disable.len(), 0);
}

#[test]
fn manual_enable_or_undo_releases_rule() {
    for undo in [false, true] {
        let mut lab = Lab::new();
        lab.arm(Policy::Auto);
        lab.resurrect();
        let id = lab.check(12).snapshots.remove(0);
        let e = lab.first();
        let mut engine = MutationEngine::new(&mut lab.r, &mut lab.s);
        if undo {
            engine.rollback_snapshot(&id).unwrap();
        } else {
            engine.enable_entry(&e).unwrap();
        }
        assert!(lab.s.guard.rules.is_empty());
        assert_eq!(lab.check(900).disabled, 0);
        assert!(lab.first().status.is_enabled());
    }
}
#[test]
fn no_write_if_backup_fails() {
    let mut lab = Lab::new();
    lab.arm(Policy::Auto);
    lab.resurrect();
    lab.s.fail_on_save = true;
    let n = lab.s.records.len();
    let result = lab.check(10);
    assert_eq!(result.failures.len(), 1);
    assert_eq!(result.disabled, 0);
    assert_eq!(lab.s.records.len(), n);
    assert!(lab.first().status.is_enabled());
    assert_eq!(lab.check(11).disabled, 0);
}
#[test]
fn notify_is_idempotent_and_no_mcp_bypass() {
    let mut lab = Lab::new();
    for args in [
        json!({"policy":"auto","id":ID}),
        json!({"policy":"auto","id":ID,"path":"*"}),
        json!({"policy":"always","id":ID}),
        json!({"policy":"auto","id":null}),
    ] {
        assert_eq!(lab.mcp("set_guard_rule", args)["isError"], true);
    }
    lab.disable();
    assert_eq!(
        lab.mcp("set_guard_rule", json!({"policy":"notify","id":ID}))["isError"],
        false
    );
    lab.resurrect();
    assert_eq!(lab.mcp("check_guard_rules", json!({}))["isError"], false);
    assert_eq!(lab.s.guard.rules[0].state, "returned");
    let events = lab.s.guard.events.len();
    assert_eq!(lab.check(1000).alerts, 0);
    assert_eq!(lab.s.guard.events.len(), events);
    assert_eq!(lab.s.records.len(), 1);
    assert_eq!(
        lab.mcp("remove_guard_rule", json!({"id":ID}))["isError"],
        false
    );
    assert!(lab.s.guard.rules.is_empty());
    assert_eq!(
        lab.mcp("inspect_menu", json!({"sample":".."}))["isError"],
        true
    );
    assert_eq!(
        lab.mcp("set_login_guard", json!({"enabled":true}))["isError"],
        true
    );
}
#[test]
fn same_name_new_command_or_missing_only_alerts() {
    let mut lab = Lab::new();
    lab.arm(Policy::Auto);
    lab.resurrect();
    lab.r.set_string(
        Hkcr,
        &format!(r"{KEY}\command"),
        "",
        r#""C:\Apps\Sync.exe" --other"#,
    );
    lab.r.set_string(
        Hkcr,
        r"*\shell\Other\command",
        "",
        r#""C:\Apps\Sync.exe" "%1""#,
    );
    assert_eq!(lab.check(10).disabled, 0);
    let rule = &lab.s.guard.rules[0];
    assert_eq!(rule.state, "review");
    assert_eq!(rule.related.len(), 1);
    lab.r.delete_key_tree(Hkcr, KEY).unwrap();
    assert_eq!(lab.check(11).disabled, 0);
    assert_eq!(lab.s.guard.rules[0].state, "missing");
}
#[test]
fn associations_and_shared_classes_have_reversible_real_origins() {
    let mut lab = Lab::default();
    for root in [
        r"SystemFileAssociations\.jpg",
        r"SystemFileAssociations\.png",
        "AllFilesystemObjects",
    ] {
        lab.r.set_string(
            Hkcr,
            &format!(r"{root}\shellex\ContextMenuHandlers\Scale"),
            "",
            CLS,
        );
        lab.r.set_string(
            Hkcr,
            &format!(r"{root}\shell\EditLocal\command"),
            "",
            r"C:\Apps\edit.exe",
        );
    }
    let report = lab.report();
    assert_eq!(report.entries.len(), 4);
    for e in &report.entries {
        if e.kind == MenuKind::ClassicCom {
            assert!(e.item_type_filter.as_ref().unwrap().contains(".png"))
        }
        let mut m = MutationEngine::new(&mut lab.r, &mut lab.s);
        let snap = m.disable_entry(e).unwrap();
        m.rollback_snapshot(&snap.snapshot_id).unwrap();
    }
    assert_eq!(lab.report().entries, report.entries);
    assert!(frcm_core::mutation::is_protected_root_path(
        r"Software\Classes\SystemFileAssociations\.png"
    ));
    assert!(frcm_core::mutation::is_protected_root_path(
        r"AllFilesystemObjects\shellex\ContextMenuHandlers"
    ));
}
#[test]
fn critical_and_ambiguous_matches_are_not_eligible() {
    let mut lab = Lab::new();
    let mut report = lab.report();
    report.entries[0].status = ItemStatus::DisabledByLegacyFlag;
    report.entries[0].protection = ProtectionLevel::SystemCritical;
    assert!(guard::set(&lab.r, &mut lab.s, &report, ID, Policy::Auto).is_err());
    lab.arm(Policy::Auto);
    lab.resurrect();
    lab.r.add_key(Hkcu, &format!(r"Software\Classes\{KEY}"));
    lab.r.add_key(Hklm, &format!(r"Software\Classes\{KEY}"));
    assert_eq!(lab.check(42).failures.len(), 1);
    assert_eq!(lab.s.records.len(), 1);
}
#[test]
fn shared_block_disarms_from_another_scope_and_tracks_new_guid() {
    let mut lab = Lab::default();
    for scope in ["*", "Directory"] {
        lab.r.set_string(
            Hkcr,
            &format!(r"{scope}\shellex\ContextMenuHandlers\Acme"),
            "",
            CLS,
        )
    }
    lab.arm(Policy::Auto);
    let dir = lab.report().entries.remove(1);
    MutationEngine::new(&mut lab.r, &mut lab.s)
        .enable_entry(&dir)
        .unwrap();
    assert!(lab.s.guard.rules.is_empty());
    lab.arm(Policy::Auto);
    let replacement = "{00000002-0222-3333-4444-000000000001}";
    lab.r
        .set_string(Hkcr, r"*\shellex\ContextMenuHandlers\Acme", "", replacement);
    assert_eq!(lab.check(40).disabled, 0);
    assert_eq!(lab.s.guard.rules[0].related.len(), 1);
    assert!(!lab.r.value_exists(Hkcu, BLOCK, replacement));
}
const DIR_ALIAS: &str = "classic_com:directory:drivemenu";
const SERVER: &str = r"C:\Apps\DriveMenu.dll";

fn register_handler(lab: &mut Lab, base: &str, name: &str, merged: &str, machine: &str) {
    let path = format!(r"{base}\shellex\ContextMenuHandlers\{name}");
    let key = format!(r"Software\Classes\{path}");
    lab.r.set_string(Hkcr, &path, "", merged);
    lab.r.set_string(Hkcu, &key, "", merged);
    lab.r.set_string(Hklm, &key, "", machine);
}

fn shared_block_lab() -> Lab {
    let mut lab = Lab::default();
    let broken = CLS.replace('}', "-}");
    // The file registration can be recovered at the same key. Neither view
    // of the directory registration supplies a valid writable class.
    register_handler(&mut lab, "*", "DriveMenu", &broken, CLS);
    register_handler(&mut lab, "Directory", "DriveMenu", &broken, &broken);
    lab.r
        .set_string(Hkcr, &format!(r"CLSID\{CLS}\InprocServer32"), "", SERVER);
    lab.env.add_existing_path(SERVER);
    lab.r.set_string(Hkcu, BLOCK, CLS, "");
    lab
}

#[test]
fn blocked_peer_corrects_display_without_changing_identity_or_guard() {
    let mut lab = shared_block_lab();
    let report = lab.report();
    let alias = report.entries.iter().find(|e| e.id == DIR_ALIAS).unwrap();
    assert_eq!(alias.status, ItemStatus::DisabledByBlockedClsid);
    assert!(alias.clsid.is_none() && alias.target_path.is_none());
    assert_eq!(
        (
            report.summary.enabled,
            report.summary.disabled,
            report.summary.blocked_clsid_count
        ),
        (0, 2, 1)
    );
    let peer = report.entries.iter().find(|e| e.clsid.is_some()).unwrap();
    let preset = export_preset(&report, "0.2.0");
    assert_eq!(preset.disabled_rules.len(), 1);
    assert_eq!(preset.disabled_rules[0].id, peer.id);

    // Simulate an existing rule created against the previous scan.
    let mut previous = report.clone();
    let old = previous
        .entries
        .iter_mut()
        .find(|e| e.id == DIR_ALIAS)
        .unwrap();
    old.status = ItemStatus::Enabled;
    old.protection_reason = None;
    guard::set(&lab.r, &mut lab.s, &previous, &peer.id, Policy::Auto).unwrap();
    let book = lab.s.guard.clone();
    let check = lab.check(42);
    assert!(!check.updated && check.failures.is_empty());
    assert_eq!((check.alerts, check.disabled), (0, 0));

    let result = lab.mcp("list_context_menus", json!({"only_disabled":true}));
    let payload: Value =
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    let row = payload["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == DIR_ALIAS)
        .unwrap();
    assert_eq!(row["status"], "disabled_blocked");
    assert_eq!(row["enabled"], false);
    assert_eq!(row["shared_block_read_only"], true);
    assert!(row["clsid"].is_null());
    for enabled in [true, false] {
        assert_eq!(
            lab.mcp(
                "toggle_context_menu",
                json!({"id":DIR_ALIAS,"enabled":enabled})
            )["isError"],
            true
        );
    }
    assert!(guard::set(&lab.r, &mut lab.s, &report, DIR_ALIAS, Policy::Notify).is_err());
    let mut engine = MutationEngine::new(&mut lab.r, &mut lab.s);
    assert!(engine.enable_entry(alias).is_err());
    assert!(engine.disable_entry(alias).is_err());
    assert!(engine.delete_entry(alias).is_err());
    assert_eq!(lab.s.guard, book);
    assert!(lab.s.records.is_empty() && lab.s.reg_scripts.is_empty());
    assert_eq!(lab.report(), report);
}

#[test]
fn shared_block_is_order_independent_across_associations_and_machine_blocks() {
    let mut lab = Lab::default();
    let class = "{ABCDEF01-0222-3333-4444-000000000001}";
    let broken = class.to_ascii_lowercase().replace('}', "-}");
    lab.r
        .set_string(Hklm, BLOCK, &class.to_ascii_lowercase(), "");
    lab.r
        .set_string(Hkcr, &format!(r"CLSID\{class}\InprocServer32"), "", SERVER);
    lab.env.add_existing_path(SERVER);
    for base in [
        "Directory",
        r"Directory\Background",
        "Folder",
        "Drive",
        "DesktopBackground",
        "AllFilesystemObjects",
        r"SystemFileAssociations\image",
    ] {
        register_handler(&mut lab, base, "DriveMenu", &broken, &broken);
    }
    // At the file scope only the first registration survives deduplication.
    // The matching name is registered later on a different file type.
    register_handler(&mut lab, "*", "OtherName", class, class);
    register_handler(
        &mut lab,
        r"SystemFileAssociations\.png",
        "DRIVEmenu",
        class,
        class,
    );
    let report = lab.report();
    assert_eq!((report.summary.total, report.summary.disabled), (8, 8));
    assert_eq!(
        report
            .entries
            .iter()
            .filter(|e| e.shared_block_read_only())
            .count(),
        7
    );
    assert_eq!(report.entries.iter().filter(|e| e.can_toggle()).count(), 1);
    lab.r.delete_value(Hklm, BLOCK, class).unwrap();
    let unblocked = lab.report();
    assert_eq!(unblocked.summary.disabled, 0);
    assert_eq!(
        unblocked.entries.iter().filter(|e| e.can_toggle()).count(),
        1
    );
    assert!(unblocked
        .entries
        .iter()
        .all(|e| !e.shared_block_read_only()));
}

#[test]
fn shared_block_requires_exact_same_name_class_views_server_and_block() {
    let broken = CLS.replace('}', "-}");
    let other = "{00000002-0222-3333-4444-000000000001}";
    let dir_machine = r"Software\Classes\Directory\shellex\ContextMenuHandlers\DriveMenu";
    let file_machine = r"Software\Classes\*\shellex\ContextMenuHandlers\DriveMenu";
    let server = format!(r"CLSID\{CLS}\InprocServer32");
    for case in [
        "no block",
        "other block",
        "malformed block",
        "different name",
        "different class",
        "conflicting machine",
        "unconfirmed peer",
        "no server",
        "missing file",
        "extra dash",
        "trailing space",
        "bad digits",
        "empty",
    ] {
        let mut lab = shared_block_lab();
        match case {
            "no block" => lab.r.delete_value(Hkcu, BLOCK, CLS).unwrap(),
            "other block" => {
                lab.r.delete_value(Hkcu, BLOCK, CLS).unwrap();
                lab.r.set_string(Hkcu, BLOCK, other, "");
            }
            "malformed block" => {
                lab.r.delete_value(Hkcu, BLOCK, CLS).unwrap();
                lab.r.set_string(Hkcu, BLOCK, &format!("{{{CLS}}}"), "");
            }
            "different name" => {
                register_handler(&mut lab, "*", "DriveMenu", other, other);
                register_handler(&mut lab, "Folder", "DriveMenuExtra", CLS, CLS);
            }
            "different class" => register_handler(&mut lab, "*", "DriveMenu", other, other),
            "conflicting machine" => lab.r.set_string(Hklm, dir_machine, "", other),
            "unconfirmed peer" => {
                register_handler(&mut lab, "*", "DriveMenu", CLS, CLS);
                lab.r.delete_value(Hklm, file_machine, "").unwrap();
            }
            "no server" => lab.r.delete_value(Hkcr, &server, "").unwrap(),
            "missing file" => lab.env = MemoryEnv::default(),
            _ => {
                let raw = match case {
                    "extra dash" => broken.replace('}', "-}"),
                    "trailing space" => format!("{broken} "),
                    "bad digits" => broken.replace('1', "X"),
                    "empty" => String::new(),
                    _ => unreachable!(),
                };
                register_handler(&mut lab, "Directory", "DriveMenu", &raw, &raw);
            }
        }
        let alias = lab
            .report()
            .entries
            .into_iter()
            .find(|e| e.id == DIR_ALIAS)
            .unwrap();
        assert!(!alias.shared_block_read_only(), "{case}");
        assert!(
            alias.status.is_enabled() && alias.clsid.is_none() && !alias.can_toggle(),
            "{case}"
        );
    }
}

#[test]
fn shared_block_follows_real_guard_and_leaves_independent_verbs_alone() {
    let mut lab = shared_block_lab();
    lab.r.set_string(
        Hkcr,
        r"Directory\shell\DriveMenu",
        "ExplorerCommandHandler",
        CLS,
    );
    let report = lab.report();
    let peer = report
        .entries
        .iter()
        .find(|e| e.kind == MenuKind::ClassicCom && e.clsid.is_some())
        .unwrap();
    guard::set(&lab.r, &mut lab.s, &report, &peer.id, Policy::Auto).unwrap();
    lab.r.delete_value(Hkcu, BLOCK, CLS).unwrap();
    assert_eq!(lab.report().summary.disabled, 0);
    let check = lab.check(42);
    assert_eq!(
        (check.disabled, check.alerts, check.snapshots.len()),
        (1, 0, 1)
    );
    let after = lab.report();
    assert_eq!(after.summary.disabled, 2);
    assert!(after
        .entries
        .iter()
        .any(|e| e.id == DIR_ALIAS && e.shared_block_read_only()));
    assert!(after
        .entries
        .iter()
        .any(|e| e.kind == MenuKind::ClassicShell && e.status.is_enabled()));
    assert_eq!(lab.s.guard.rules.len(), 1);
    assert_eq!(lab.s.records.len(), 1);
}

#[test]
fn invalid_user_value_needs_matching_machine_server() {
    let mut lab = Lab::default();
    let p = r"*\shellex\ContextMenuHandlers\DriveMenu";
    lab.r.set_string(Hkcr, p, "", &CLS.replace('}', "-}"));
    lab.r
        .set_string(Hklm, &format!(r"Software\Classes\{p}"), "", CLS);
    assert!(lab.first().clsid.is_none());
    lab.r.add_key(Hkcr, &format!(r"CLSID\{CLS}\InprocServer32"));
    assert_eq!(lab.first().clsid.as_deref(), Some(CLS));
    lab.r.set_string(Hkcr, p, "", "invalid");
    assert!(lab.first().clsid.is_none());
}
#[test]
fn library_override_and_rollback_use_only_the_leaf() {
    let mut lab = Lab::default();
    let p = r"Folder\shellex\ContextMenuHandlers\Library Location";
    let native = format!(r"Software\Classes\{p}");
    let id = "{3DAD6C5D-2167-4CAE-9914-F99E41C12CFA}";
    lab.r.set_string(Hklm, &native, "", id);
    lab.r.set_string(Hkcr, p, "", id);
    let entry = lab.first();
    let mut m = MutationEngine::new(&mut lab.r, &mut lab.s);
    let snap = m.hide_library(&entry).unwrap();
    assert!(m.hide_library(&entry).is_err());
    m.rollback_snapshot(&snap.snapshot_id).unwrap();
    assert!(!lab.r.key_exists(Hkcu, &native));
    assert_eq!(lab.r.value_string(Hklm, &native, "").unwrap(), id);
    let mut m = MutationEngine::new(&mut lab.r, &mut lab.s);
    m.hide_library(&entry).unwrap();
    m.enable_entry(&entry).unwrap();
    assert!(!lab.r.key_exists(Hkcu, &native));
}
#[cfg(windows)]
#[test]
fn login_backup_preserves_other_run_values_and_refuses_replacement() {
    let mut lab = Lab::default();
    lab.r.set_string(Hkcu, RUN, "Other", "unchanged");
    lab.r.set_string(
        Hkcu,
        RUN,
        "FuckRightClickMenu.Guard",
        &guard::login_command().unwrap(),
    );
    let out = MutationEngine::new(&mut lab.r, &mut lab.s)
        .clear_legacy_login()
        .unwrap();
    assert!(!guard::login_enabled(&lab.r).unwrap());
    assert!(!lab.s.reg_scripts[0].1.contains("[-HKEY_CURRENT_USER"));
    for args in [json!({}), json!({"snapshot_id":out.snapshot_id})] {
        assert_eq!(lab.mcp("rollback_snapshot", args)["isError"], true);
        assert!(!guard::login_enabled(&lab.r).unwrap());
    }
    MutationEngine::new(&mut lab.r, &mut lab.s)
        .rollback_from_gui(&out.snapshot_id)
        .unwrap();
    assert!(guard::login_enabled(&lab.r).unwrap());
    assert_eq!(lab.r.value_string(Hkcu, RUN, "Other").unwrap(), "unchanged");
    lab.r
        .set_string(Hkcu, RUN, "FuckRightClickMenu.Guard", "other");
    assert!(MutationEngine::new(&mut lab.r, &mut lab.s)
        .clear_legacy_login()
        .is_err());
}
#[test]
fn smooth_renderer_is_default_for_new_and_legacy_profiles() {
    assert!(!AppConfig::default().gpu_rendering);
    assert!(
        !serde_json::from_str::<AppConfig>(r#"{"theme":"dark"}"#)
            .unwrap()
            .gpu_rendering
    );
    assert!(
        serde_json::from_str::<AppConfig>(r#"{"gpu_rendering":true}"#)
            .unwrap()
            .gpu_rendering
    );
}
#[test]
fn blocked_guard_vault_does_not_fallback_to_portable_rules() {
    let mut store = FileSnapshotStore::new(std::env::temp_dir().join("frcm-unavailable"))
        .with_guard_dir(Err("unverified guard copy".into()));
    assert!(store.guard_book().is_err());
    assert!(store.save_guards(&guard::GuardBook::default()).is_err());
}
#[test]
fn default_profile_and_legacy_profiles_never_start_tray() {
    assert!(!AppConfig::default().guard_tray);
    assert!(
        !serde_json::from_str::<AppConfig>(r#"{"mcp_enabled":true}"#)
            .unwrap()
            .guard_tray
    );
}

#[test]
fn exact_marker_migration_and_guard_history() {
    let mut l = Lab::new();
    let raw = RegistryValue::Binary {
        reg_type: 1,
        bytes: vec![],
    };
    l.r.set_value(Hkcr, KEY, "LegacyDisable", &raw).unwrap();
    let rep = l.report();
    guard::set(&l.r, &mut l.s, &rep, ID, Policy::Auto).unwrap();
    let mut legacy = json!(l.s.guard);
    legacy["rules"][0].as_object_mut().unwrap().remove("marks");
    l.s.guard = serde_json::from_value(legacy).unwrap();
    l.check(1);
    l.resurrect();
    assert_eq!(l.check(10).disabled, 1);
    assert_eq!(
        l.r.checked_value(Hkcr, KEY, "LegacyDisable").unwrap(),
        Some(raw)
    );
    let rec = l.s.list().unwrap().remove(0);
    assert!(!rec.quick_undo(&l.s.guard));
    assert_eq!(rec.origin.as_deref(), Some("guard"));
    assert!(MutationEngine::new(&mut l.r, &mut l.s)
        .rollback_latest()
        .is_err());
    assert_eq!(l.s.guard.rules.len(), 1);
}
#[test]
fn static_clsid_is_not_a_shared_switch() {
    let mut l = Lab::new();
    l.r.set_string(Hkcr, KEY, "ExplorerCommandHandler", CLS);
    l.arm(Policy::Auto);
    l.r.set_string(Hkcr, r"Directory\shellex\ContextMenuHandlers\Acme", "", CLS);
    let report = l.report();
    let com = report
        .entries
        .iter()
        .find(|e| e.kind == MenuKind::ClassicCom)
        .unwrap();
    assert!(!l.s.guard.rules[0].covers(com));
    assert_eq!(management::peers(&report, com).len(), 1);
    MutationEngine::new(&mut l.r, &mut l.s)
        .disable_entry(com)
        .unwrap();
    let current = l.report();
    guard::set(&l.r, &mut l.s, &current, &com.id, Policy::Auto).unwrap();
    MutationEngine::new(&mut l.r, &mut l.s)
        .enable_entry(com)
        .unwrap();
    assert_eq!(l.s.guard.rules[0].id, ID);
    assert_eq!(l.s.guard.rules.len(), 1);
    assert_eq!(l.s.records[0].origin.as_deref(), Some("manual"));
}

use mutation::batch::{preview, Action};
#[test]
fn preview_is_read_only_deduplicated_and_rechecked() {
    let mut l = Lab::default();
    for scope in ["*", "Directory"] {
        l.r.set_string(
            Hkcr,
            &format!(r"{scope}\shellex\ContextMenuHandlers\Acme"),
            "",
            CLS,
        )
    }
    let report = l.report();
    let ids: Vec<_> = report.entries.iter().map(|e| e.id.clone()).collect();
    let p = preview(&l.r, &l.s.guard, &report, Action::DisableAuto, &ids).unwrap();
    assert_eq!((p.switches, p.affected, p.writes), (1, 2, 1));
    assert!(l.s.records.is_empty());
    assert!(MutationEngine::new(&mut l.r, &mut l.s)
        .apply_batch(&report, Action::Disable, &ids, &p.token)
        .is_err());
    let out = MutationEngine::new(&mut l.r, &mut l.s)
        .apply_batch(&report, p.action, &ids, &p.token)
        .unwrap();
    assert_eq!(l.s.guard.rules.len(), 1);
    assert!(l.r.value_exists(Hkcu, BLOCK, CLS));
    assert_eq!(l.s.records.len(), 1);
    MutationEngine::new(&mut l.r, &mut l.s)
        .rollback_snapshot(&out.snapshot_id)
        .unwrap();
    assert!(!l.r.value_exists(Hkcu, BLOCK, CLS));
    assert!(l.s.guard.rules.is_empty());
}
#[test]
fn stale_plan_or_partial_failure_never_arms_or_leaves_first_edit() {
    let mut l = Lab::new();
    let key = r"*\shell\Zulu";
    l.r.set_string(Hkcr, &format!(r"{key}\command"), "", r"C:\Apps\Sync.exe");
    let rep = l.report();
    let ids: Vec<_> = rep.entries.iter().map(|e| e.id.clone()).collect();
    let p = preview(&l.r, &l.s.guard, &rep, Action::DisableAuto, &ids).unwrap();
    assert_eq!(p.writes, 2);
    let mut stale = rep.clone();
    stale.entries[0].command = None;
    assert!(MutationEngine::new(&mut l.r, &mut l.s)
        .apply_batch(&stale, p.action, &ids, &p.token)
        .is_err());
    assert!(l.s.records.is_empty());
    l.r.fail_write_paths.insert(key.to_ascii_lowercase());
    assert!(MutationEngine::new(&mut l.r, &mut l.s)
        .apply_batch(&rep, p.action, &ids, &p.token)
        .is_err());
    assert!(!l.r.value_exists(Hkcr, KEY, "LegacyDisable"));
    assert!(l.s.guard.rules.is_empty());
}
#[test]
fn accepted_baseline_is_independent_and_ignore_is_exact() {
    let mut l = Lab::new();
    let mut h = management::History::default();
    l.disable();
    let initial = management::capture(&l.report());
    h.confirm(&initial);
    h.observe(initial);
    l.resurrect();
    let mut new = management::capture(&l.report());
    assert_eq!(h.compare(&new, false)[0].kinds, ["returned"]);
    h.ignore(&new, ID);
    h.observe(new.clone());
    assert!(!h.observe(new.clone()));
    assert!(h.compare(&new, false).is_empty());
    assert_eq!(h.compare(&new, true).len(), 1);
    new.get_mut(ID).unwrap().command = None;
    assert!(h.compare(&new, false)[0].kinds.contains(&"command"));
    assert_eq!(h.compare(&Default::default(), false)[0].kinds, ["missing"]);
}

#[test]
fn allow_rechecks_on_deadline_and_session_boundary_without_counting_revives() {
    for (minutes, run) in [
        (5, guard::Run::Normal),
        (30, guard::Run::Startup),
        (60, guard::Run::Normal),
        (0, guard::Run::Closing),
        (0, guard::Run::Startup),
    ] {
        let mut l = Lab::new();
        l.arm(Policy::Auto);
        let rep = l.report();
        guard::allow(&mut l.r, &mut l.s, &rep, ID, minutes, 100).unwrap();
        assert!(l.first().status.is_enabled());
        assert_eq!(l.check(120).disabled, 0);
        assert_eq!(
            l.s.guard.delay(120),
            (minutes != 0).then(|| minutes * 60 - 20)
        );
        let rep = l.report();
        let check = guard::run(&mut l.r, &mut l.s, &rep, 150 + minutes * 60, run).unwrap();
        assert_eq!(check.disabled, 1);
        assert_eq!(l.s.guard.rules[0].count, 0);
        assert!(!l.first().status.is_enabled());
        assert_eq!(l.s.guard.rules[0].until, None);
    }
}
#[test]
fn temporary_pass_never_blocks_replacement_and_watches_never_disable() {
    let mut l = Lab::new();
    l.arm(Policy::Auto);
    let rep = l.report();
    let app = management::identify(&l.first());
    guard::watch_app(&mut l.s, &rep, &app.id, true).unwrap();
    guard::allow(&mut l.r, &mut l.s, &rep, ID, 5, 1).unwrap();
    l.r.set_string(
        Hkcr,
        &format!(r"{KEY}\command"),
        "",
        r"C:\Apps\Sync.exe /changed",
    );
    l.r.set_string(
        Hkcr,
        r"Directory\shell\New\command",
        "",
        r"C:\Apps\Sync.exe",
    );
    let check = l.check(305);
    assert_eq!(check.disabled, 0);
    assert_eq!(l.s.guard.rules[0].state, "review");
    assert!(l.s.guard.events.iter().any(|e| e.state == "new_app_menu"));
    assert_eq!(l.check(306).alerts, 0);
    assert!(l.report().entries.iter().all(|e| e.status.is_enabled()));
}

fn payload(r: Value) -> Value {
    assert_eq!(r["isError"], false, "{r}");
    serde_json::from_str(r["content"][0]["text"].as_str().unwrap()).unwrap()
}
#[test]
fn mcp_read_only_cannot_indirectly_repair_or_change_history() {
    let mut l = Lab::new();
    l.arm(Policy::Auto);
    l.resurrect();
    let before = l.s.guard.clone();
    for (name, args, deny) in [
        ("get_guard_health", json!({}), false),
        ("get_guard_events", json!({"days":7}), false),
        ("get_menu_changes", json!({}), false),
        ("get_menu_dependencies", json!({"id":ID}), false),
        ("diagnose_menu", json!({"id":ID}), false),
        ("list_menu_apps", json!({}), false),
        (
            "preview_batch_operation",
            json!({"action":"disable","ids":[ID]}),
            false,
        ),
        (
            "apply_batch_operation",
            json!({"confirm":true,"token":"anything","action":"disable","ids":[ID]}),
            true,
        ),
        ("check_guard_rules", json!({}), true),
        ("remove_guard_rule", json!({"id":ID}), true),
        (
            "toggle_context_menu",
            json!({"id":ID,"enabled":false}),
            true,
        ),
        ("rollback_snapshot", json!({"confirm":true}), true),
    ] {
        let req = json!({"id":1,"jsonrpc":"2.0","method":"tools/call","params":{"name":name,"arguments":args}});
        let out = mcp::dispatch(
            &req,
            &mut l.r,
            &l.env,
            &mut l.s,
            &mut MemorySendToStore::default(),
            None,
            mcp::Access::ReadOnly,
        );
        assert!(out.mutated_action.is_none());
        let result = out.response.unwrap()["result"].clone();
        assert_eq!(result["isError"], deny, "{name} {result}");
        if name == "get_guard_health" {
            assert_eq!(payload(result)["rules"][0]["current"], "returned")
        }
    }
    assert!(l.first().status.is_enabled());
    assert_eq!(l.s.guard, before);
    assert_eq!(l.s.records.len(), 1);
    assert!(l.s.history.latest.is_none());
}
#[test]
fn mcp_full_pagination_and_replay_protection() {
    let mut l = Lab::new();
    for i in 0..240 {
        l.r.set_string(
            Hkcr,
            &format!(r"Directory\shell\extra{i}\command"),
            "",
            r"C:\Apps\Sync.exe",
        );
    }
    let page = payload(l.mcp("list_context_menus", json!({"limit":200})));
    assert_eq!(page["next_offset"], 200);
    let req = json!({"offset":200,"revision":page["revision"]});
    let end = payload(l.mcp("list_context_menus", req.clone()));
    assert_eq!(end["returned"], 41);
    assert!(end["next_offset"].is_null());
    let p = payload(l.mcp(
        "preview_batch_operation",
        json!({"ids":[ID],"action":"disable"}),
    ));
    let apply = json!({"ids":[ID],"action":"disable","confirm":true,"token":p["token"]});
    payload(l.mcp("apply_batch_operation", apply.clone()));
    assert_eq!(l.mcp("apply_batch_operation", apply)["isError"], true);
    assert_eq!(l.mcp("list_context_menus", req)["isError"], true);
    assert_eq!(
        l.mcp(
            "preview_batch_operation",
            json!({"ids":[123],"action":"disable"})
        )["isError"],
        true
    );
}

#[test]
fn remove_rule_never_disables_a_returned_entry_and_undo_restores_policy() {
    let mut l = Lab::new();
    l.arm(Policy::Notify);
    l.resurrect();
    let rep = l.report();
    let ids = [ID.to_string()];
    let p = preview(&l.r, &l.s.guard, &rep, Action::Remove, &ids).unwrap();
    assert_eq!(p.writes, 0);
    let out = MutationEngine::new(&mut l.r, &mut l.s)
        .apply_batch(&rep, p.action, &ids, &p.token)
        .unwrap();
    assert!(l.first().status.is_enabled());
    assert!(l.s.guard.rules.is_empty());
    MutationEngine::new(&mut l.r, &mut l.s)
        .rollback_snapshot(&out.snapshot_id)
        .unwrap();
    assert_eq!(l.s.guard.rules[0].policy, Policy::Notify);
    assert!(l.first().status.is_enabled());
}
#[test]
fn shared_critical_and_changed_rules_stop_batch() {
    let mut l = Lab::default();
    for scope in ["*", "Directory"] {
        l.r.set_string(
            Hkcr,
            &format!(r"{scope}\shellex\ContextMenuHandlers\Acme"),
            "",
            CLS,
        )
    }
    let mut rep = l.report();
    let ids = [rep.entries[0].id.clone()];
    rep.entries[1].protection = ProtectionLevel::SystemCritical;
    let p = preview(&l.r, &l.s.guard, &rep, Action::Disable, &ids).unwrap();
    assert_eq!(p.switches, 0);
    assert_eq!(p.writes, 0);
    assert!(p.items[0].reason.is_some());
    let rep = l.report();
    let p = preview(&l.r, &l.s.guard, &rep, Action::DisableAuto, &ids).unwrap();
    let out = MutationEngine::new(&mut l.r, &mut l.s)
        .apply_batch(&rep, p.action, &ids, &p.token)
        .unwrap();
    let rep = l.report();
    guard::set(&l.r, &mut l.s, &rep, &ids[0], Policy::Notify).unwrap();
    assert!(MutationEngine::new(&mut l.r, &mut l.s)
        .rollback_snapshot(&out.snapshot_id)
        .is_err());
    assert!(l.r.value_exists(Hkcu, BLOCK, CLS));
    assert_eq!(l.s.guard.rules[0].policy, Policy::Notify)
}
#[test]
fn batch_enable_restores_both_noncanonical_flags_on_undo() {
    let mut l = Lab::new();
    let a = RegistryValue::Binary {
        reg_type: 1,
        bytes: vec![],
    };
    let b = RegistryValue::Dword(99);
    for (k, v) in [("LegacyDisable", &a), ("ProgrammaticAccessOnly", &b)] {
        l.r.set_value(Hkcr, KEY, k, v).unwrap()
    }
    let rep = l.report();
    let ids = [ID.to_owned()];
    let p = preview(&l.r, &l.s.guard, &rep, Action::Enable, &ids).unwrap();
    assert_eq!(p.writes, 2);
    let out = MutationEngine::new(&mut l.r, &mut l.s)
        .apply_batch(&rep, p.action, &ids, &p.token)
        .unwrap();
    assert!(l.first().status.is_enabled());
    MutationEngine::new(&mut l.r, &mut l.s)
        .rollback_snapshot(&out.snapshot_id)
        .unwrap();
    assert_eq!(
        l.r.checked_value(Hkcr, KEY, "LegacyDisable").unwrap(),
        Some(a)
    );
    assert_eq!(
        l.r.checked_value(Hkcr, KEY, "ProgrammaticAccessOnly")
            .unwrap(),
        Some(b)
    );
}
#[test]
fn app_labels_are_hints_and_never_replace_identity() {
    let mut e = Lab::new().first();
    let id = e.id.clone();
    for (path, product) in [
        (r"C:\Apps\BaiduNetdisk\shell.dll", "baidunetdisk"),
        (r"D:\Apps\QuarkCloudDrive\shell.dll", "quark"),
        (r"C:\Thunder\shell.dll", "thunder"),
    ] {
        e.target_path = Some(path.into());
        let app = management::identify(&e);
        assert_eq!(app.id, format!("product:{product}"));
        assert_eq!(e.id, id);
    }
    e.target_path = None;
    e.display_name = "百度网盘".into();
    assert_eq!(management::identify(&e).id, "unknown");
}
#[test]
fn outdated_sign_in_guard_refuses_writes_and_legacy_book_still_decodes() {
    let old: guard::GuardBook = serde_json::from_value(json!({"rules":[],"events":[]})).unwrap();
    assert_eq!(old, guard::GuardBook::default());
    let mut store = FileSnapshotStore::new(Default::default()).with_outdated_guard(true);
    assert!(store.ensure_guard_writable().is_err());
    assert!(store.save_guards(&old).is_err());
}

#[test]
fn corroborated_alias_is_reported_but_never_a_batch_write_target() {
    let mut l = shared_block_lab();
    let rep = l.report();
    let alias = rep.entries.iter().find(|e| e.id == DIR_ALIAS).unwrap();
    let real = rep.entries.iter().find(|e| e.clsid.is_some()).unwrap();
    assert!(alias.clsid.is_none());
    assert_eq!(management::peers(&rep, alias).len(), 2);
    let alias_only = preview(
        &l.r,
        &l.s.guard,
        &rep,
        Action::Enable,
        &[DIR_ALIAS.to_owned()],
    )
    .unwrap();
    assert_eq!(alias_only.switches, 0);
    assert_eq!(alias_only.writes, 0);
    let p = preview(
        &l.r,
        &l.s.guard,
        &rep,
        Action::Enable,
        std::slice::from_ref(&real.id),
    )
    .unwrap();
    assert_eq!((p.affected, p.switches, p.writes), (2, 1, 1));
    assert_eq!(
        l.mcp("toggle_context_menu", json!({"id":real.id,"enabled":true}))["isError"],
        true
    );
    assert!(l.r.value_exists(Hkcu, BLOCK, CLS));
    let v = payload(l.mcp("get_menu_dependencies", json!({"id":DIR_ALIAS})));
    assert_eq!(v["peers"].as_array().unwrap().len(), 2);
}

#[test]
fn access_filters_discovery_and_actual_actions_together() {
    let mut l = Lab::new();
    let mut sendto = MemorySendToStore::default();
    for (access, n) in [
        (mcp::Access::ReadOnly, 22),
        (mcp::Access::Suggest, 22),
        (mcp::Access::Standard, 28),
        (mcp::Access::Advanced, 38),
    ] {
        let request = json!({"id":1,"jsonrpc":"2.0","method":"tools/list"});
        let list = mcp::dispatch(
            &request,
            &mut l.r,
            &l.env,
            &mut l.s,
            &mut sendto,
            None,
            access,
        );
        let data = list.response.unwrap();
        let tools = data["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), n);
        let high = tools.iter().any(|d| d["name"] == "create_custom_menu");
        assert_eq!(high, access == mcp::Access::Advanced);
        let req = json!({"id":2,"jsonrpc":"2.0","method":"tools/call","params":{"name":"create_custom_menu","arguments":{"scope":"file","display_name":"Demo","command":"demo.exe","confirm":!high}}});
        let out = mcp::dispatch(&req, &mut l.r, &l.env, &mut l.s, &mut sendto, None, access);
        assert_eq!(out.response.unwrap()["result"]["isError"], true);
        assert!(out.mutated_action.is_none());
        assert!(l.s.records.is_empty());
    }
}
#[test]
fn pass_snapshot_failure_keeps_protection_and_keeps_flags() {
    let mut l = Lab::new();
    l.arm(Policy::Auto);
    let before = l.s.guard.clone();
    let report = l.report();
    l.s.fail_on_save = true;
    assert!(guard::allow(&mut l.r, &mut l.s, &report, ID, 5, 1).is_err());
    assert_eq!(l.s.guard, before);
    assert_eq!(l.report(), report);
    assert!(guard::allow(&mut l.r, &mut l.s, &report, ID, u64::MAX, 1).is_err());
    assert_eq!(l.s.guard, before);
}
#[test]
fn marker_migration_does_not_rewrite_portable_v02_json() {
    let mut l = Lab::new();
    l.disable();
    let mut doc = json!(l.s.records[0]);
    doc.as_object_mut().unwrap().remove("origin");
    let legacy: SnapshotRecord = serde_json::from_value(doc.clone()).unwrap();
    assert_eq!(json!(legacy), doc);
    assert!(!legacy.quick_undo(&l.s.guard));
    l.s.guard.events.push(guard::Event {
        time: 1,
        id: ID.into(),
        snapshot: Some(legacy.id.clone()),
        state: "reblocked".into(),
    });
    assert!(!legacy.quick_undo(&l.s.guard));
}
fn triple() -> Lab {
    let mut l = Lab::new();
    for verb in ["Acme", "Zulu"] {
        l.r.set_string(
            Hkcr,
            &format!(r"*\shell\{verb}\command"),
            "",
            r"C:\Apps\Sync.exe",
        );
    }
    l
}
fn batch_all(l: &mut Lab, action: Action) -> Result<MutationOutcome, MutationError> {
    let rep = l.report();
    let ids: Vec<_> = rep.entries.iter().map(|e| e.id.clone()).collect();
    let p = preview(&l.r, &l.s.guard, &rep, action, &ids)?;
    MutationEngine::new(&mut l.r, &mut l.s).apply_batch(&rep, p.action, &ids, &p.token)
}
fn undo(l: &mut Lab, id: &str) -> Result<SnapshotRecord, MutationError> {
    MutationEngine::new(&mut l.r, &mut l.s).rollback_snapshot(id)
}
#[test]
fn denied_set_and_delete_at_every_position_compensate_only_written_prefix() {
    for verb in ["acme", "syncmenu", "zulu"] {
        let mut l = triple();
        l.r.fail_write_paths.insert(format!(r"*\shell\{verb}"));
        assert!(batch_all(&mut l, Action::DisableAuto).is_err());
        assert!(l.s.records[0].rolled_back);
        assert_eq!(l.report().summary.disabled, 0);
        assert!(l.s.guard.rules.is_empty());
    }
}
#[test]
fn third_party_changes_to_unwritten_or_written_values_are_not_reverted() {
    for verb in ["Zulu", "Acme"] {
        let mut l = triple();
        let key = format!(r"*\shell\{verb}");
        l.r.fail_write_paths.insert(KEY.to_ascii_lowercase());
        l.r.change_on_failure = Some((
            Hkcr,
            key.clone(),
            "LegacyDisable".into(),
            RegistryValue::Sz("external".into()),
        ));
        assert!(batch_all(&mut l, Action::Disable).is_err());
        assert_eq!(
            l.r.value_string(Hkcr, &key, "LegacyDisable").as_deref(),
            Some("external")
        );
        assert_eq!(l.s.records[0].pending(), verb == "Acme");
    }
}
#[test]
fn joint_undo_failure_in_registry_or_rules_can_be_resumed_after_restart() {
    for rules in [true, false] {
        let mut l = triple();
        let id = batch_all(&mut l, Action::DisableAuto).unwrap().snapshot_id;
        if rules {
            l.s.fail_rules = true;
        } else {
            l.r.fail_write_paths.insert(KEY.to_ascii_lowercase());
        }
        assert!(undo(&mut l, &id).is_err());
        assert_eq!(l.report().summary.disabled, 3);
        assert_eq!(l.s.guard.rules.len(), 3);
        assert!(l.s.load(&id).unwrap().pending());
        let rep = l.report();
        assert!(guard::run(&mut l.r, &mut l.s, &rep, 0, guard::Run::Startup).is_err());
        l.s.fail_rules = false;
        l.r.fail_write_paths.clear();
        assert!(undo(&mut l, &id).unwrap().rolled_back);
        assert_eq!(l.report().summary.disabled, 0);
        assert!(l.s.guard.rules.is_empty());
    }
}
#[test]
fn final_history_error_after_guard_commit_is_idempotent() {
    let mut l = triple();
    let id = batch_all(&mut l, Action::DisableAuto).unwrap().snapshot_id;
    l.s.fail_final_mark = true;
    assert!(undo(&mut l, &id).is_err());
    assert!(l.s.guard.rules.is_empty());
    assert_eq!(l.report().summary.disabled, 0);
    let events = l.s.guard.events.clone();
    l.s.fail_final_mark = false;
    assert!(undo(&mut l, &id).unwrap().rolled_back);
    assert_eq!(events, l.s.guard.events);
    assert!(undo(&mut l, &id).is_err());
}
#[test]
fn rollback_rechecks_command_and_critical_delegates_before_any_write() {
    for delegate in [false, true] {
        let mut l = triple();
        let id = batch_all(&mut l, Action::DisableAuto).unwrap().snapshot_id;
        let path = format!(r"{KEY}\command");
        if delegate {
            l.r.set_string(
                Hkcr,
                &path,
                "DelegateExecute",
                "{09799AFB-AD67-11D1-ABCD-00C04FC30936}",
            )
        } else {
            l.r.set_string(Hkcr, &path, "", r"C:\Apps\Sync.exe /other")
        }
        assert!(undo(&mut l, &id).is_err());
        assert_eq!(l.s.guard.rules.len(), 3);
        assert_eq!(l.report().summary.disabled, 3);
        assert_eq!(l.s.records.len(), 1);
    }
}
#[test]
fn guard_telemetry_is_not_policy_drift() {
    let mut l = Lab::new();
    let id = batch_all(&mut l, Action::DisableAuto).unwrap().snapshot_id;
    l.resurrect();
    assert_eq!(l.check(101).disabled, 1);
    assert_eq!(l.s.guard.rules[0].count, 1);
    undo(&mut l, &id).unwrap();
    assert!(l.first().status.is_enabled());
    assert!(l.s.guard.rules.is_empty());
}
#[test]
fn first_launch_already_returned_never_guesses_a_legacy_marker() {
    let mut l = Lab::new();
    l.arm(Policy::Auto);
    let mut b = json!(l.s.guard);
    b["rules"][0].as_object_mut().unwrap().remove("marks");
    l.s.guard = serde_json::from_value(b).unwrap();
    l.resurrect();
    let rep = l.report();
    let result = guard::run(&mut l.r, &mut l.s, &rep, 123, guard::Run::Startup).unwrap();
    assert_eq!(result.disabled, 0);
    assert_eq!(l.s.guard.rules[0].state, "review");
    assert!(l.first().status.is_enabled());
}
#[test]
fn first_launch_can_use_verified_batch_evidence() {
    let mut l = Lab::new();
    batch_all(&mut l, Action::DisableAuto).unwrap();
    let mut b = json!(l.s.guard);
    b["rules"][0].as_object_mut().unwrap().remove("marks");
    l.s.guard = serde_json::from_value(b).unwrap();
    l.resurrect();
    assert_eq!(l.check(123).disabled, 1);
}
#[test]
fn unblocked_alias_needs_confirmation_and_roundtrips() {
    let mut l = shared_block_lab();
    l.r.live_env = l.env.clone();
    l.r.delete_value(Hkcu, BLOCK, CLS).unwrap();
    let rep = l.report();
    let real = rep.entries.iter().find(|e| e.clsid.is_some()).unwrap();
    let alias = rep.entries.iter().find(|e| e.id == DIR_ALIAS).unwrap();
    assert!(!alias.can_toggle() && alias.status.is_enabled());
    assert_eq!(management::peers(&rep, real).len(), 2);
    assert_eq!(
        l.mcp("toggle_context_menu", json!({"id":real.id,"enabled":false}))["isError"],
        true
    );
    let out = batch_all(&mut l, Action::DisableAuto).unwrap();
    assert_eq!(out.affected_count, 2);
    assert_eq!(l.report().summary.disabled, 2);
    undo(&mut l, &out.snapshot_id).unwrap();
    assert_eq!(l.report().summary.disabled, 0);
}
#[test]
fn machine_block_is_preserved_along_with_user_block_and_rule() {
    let mut l = shared_block_lab();
    l.r.set_string(Hklm, BLOCK, CLS, "machine");
    let rep = l.report();
    let e = rep.entries.iter().find(|e| e.clsid.is_some()).unwrap();
    guard::set(&l.r, &mut l.s, &rep, &e.id, Policy::Auto).unwrap();
    assert!(MutationEngine::new(&mut l.r, &mut l.s)
        .enable_entry(e)
        .is_err());
    assert!(l.r.value_exists(Hkcu, BLOCK, CLS));
    assert!(l.r.value_exists(Hklm, BLOCK, CLS));
    assert_eq!(l.s.guard.rules.len(), 1);
    assert!(l.s.records.is_empty());
}

#[test]
fn compatible_update_copies_authoritative_rules_without_replacing_tray_settings() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(snapshot::new_snapshot_id().0);
    let data = root.join("data");
    let mut portable = FileSnapshotStore::new(data.join("backups"));
    let mut protected = FileSnapshotStore::new(root.join("login"));
    let mut lab = Lab::new();
    lab.arm(Policy::Auto);
    portable.save_guards(&lab.s.guard).unwrap();
    let mut live = lab.s.guard.clone();
    live.rules[0].policy = Policy::Notify;
    live.rules[0].count = 42;
    live.watching
        .insert("product:example".into(), Default::default());
    protected.save_guards(&live).unwrap();
    let cfg = AppConfig {
        guard_tray: true,
        mcp_auth_token: "x".repeat(64),
        mcp_enabled: true,
        ..Default::default()
    };
    cfg.save(&data).unwrap();
    let store = FileSnapshotStore::new(portable.backups_dir().into())
        .with_guard_dir(Ok(Some(root.join("login"))))
        .with_outdated_guard(true);
    let dest = upgrade::prepare_update(&store).unwrap();
    let archived = FileSnapshotStore::new(dest.join("backups"));
    assert_eq!(archived.guard_book().unwrap(), live);
    assert_eq!(portable.guard_book().unwrap(), lab.s.guard);
    assert_eq!(protected.guard_book().unwrap(), live);
    assert_eq!(AppConfig::load_or_default(&data), cfg);
    assert!(AppConfig::load_or_default(&dest).mcp_auth_token.is_empty());
    assert!(store.ensure_guard_writable().is_err());
    assert!(dest.join("complete.json").exists());
    live.rules[0].until = Some(0);
    protected.save_guards(&live).unwrap();
    assert!(upgrade::prepare_update(&store).is_err());
}

#[test]
fn legacy_upgrade_does_not_invent_disable_marks_or_expand_authority() {
    let mut lab = Lab::new();
    lab.arm(Policy::Notify);
    let mut raw = serde_json::to_value(&lab.s.guard).unwrap();
    let rule = raw["rules"][0].as_object_mut().unwrap();
    rule.remove("marks");
    rule.remove("until");
    for key in ["watching", "undo"] {
        raw.as_object_mut().unwrap().remove(key);
    }
    let mut book: guard::GuardBook = serde_json::from_value(raw.clone()).unwrap();
    upgrade::validate_rules(&book).unwrap();
    assert_eq!(book.rules[0].policy, Policy::Notify);
    assert_eq!(serde_json::to_value(&book).unwrap(), raw);
    book.rules.push(book.rules[0].clone());
    assert!(upgrade::validate_rules(&book).is_err());
    raw["rules"][0]["extra_authority"] = true.into();
    assert!(serde_json::from_value::<guard::GuardBook>(raw).is_err());
}
#[test]
fn remove_during_a_pass_requires_an_explicit_outcome() {
    for action in ["keep_enabled", "restore"] {
        let mut l = Lab::new();
        l.arm(Policy::Auto);
        let rep = l.report();
        guard::allow(&mut l.r, &mut l.s, &rep, ID, 5, 100).unwrap();
        assert!(guard::remove(&mut l.s, ID).is_err());
        assert_eq!(
            l.mcp("remove_guard_rule", json!({"id":ID,"pass_action":action}))["isError"],
            true
        );
        assert_eq!(
            l.mcp(
                "remove_guard_rule",
                json!({"id":ID,"pass_action":action,"confirm":true})
            )["isError"],
            false
        );
        assert_eq!(l.first().status.is_enabled(), action == "keep_enabled");
        assert!(l.s.guard.rules.is_empty());
    }
}
#[test]
fn eighteen_synthetic_rules_survive_migration_and_failed_exit_retry() {
    let mut l = Lab::new();
    for i in 1..18 {
        l.r.set_string(
            Hkcr,
            &format!(r"*\shell\Vendor{i}\command"),
            "",
            r"C:\Apps\Sync.exe",
        );
    }
    batch_all(&mut l, Action::DisableAuto).unwrap();
    let mut old = json!(l.s.guard);
    for rule in old["rules"].as_array_mut().unwrap() {
        rule.as_object_mut().unwrap().remove("marks");
    }
    l.s.guard = serde_json::from_value(old).unwrap();
    let report = l.report();
    guard::run(&mut l.r, &mut l.s, &report, 5, guard::Run::Startup).unwrap();
    assert_eq!(l.s.guard.rules.len(), 18);
    guard::allow(&mut l.r, &mut l.s, &report, ID, 0, 10).unwrap();
    l.r.fail_write_paths.insert(KEY.to_ascii_lowercase());
    let rep = l.report();
    assert!(
        !guard::run(&mut l.r, &mut l.s, &rep, 15, guard::Run::Closing)
            .unwrap()
            .failures
            .is_empty()
    );
    l.r.fail_write_paths.clear();
    guard::run(&mut l.r, &mut l.s, &rep, 16, guard::Run::Startup).unwrap();
    assert_eq!(l.report().summary.disabled, 18);
    assert_eq!(l.s.guard.rules.len(), 18);
}
#[test]
fn consumed_preview_is_invalid_after_complete_undo() {
    let mut l = Lab::new();
    let rep = l.report();
    let ids = [ID.to_string()];
    let p = preview(&l.r, &l.s.guard, &rep, Action::Disable, &ids).unwrap();
    let id = MutationEngine::new(&mut l.r, &mut l.s)
        .apply_batch(&rep, p.action, &ids, &p.token)
        .unwrap()
        .snapshot_id;
    undo(&mut l, &id).unwrap();
    assert_eq!(rep, l.report());
    assert!(MutationEngine::new(&mut l.r, &mut l.s)
        .apply_batch(&rep, p.action, &ids, &p.token)
        .is_err());
    assert!(l.first().status.is_enabled());
}
#[test]
fn http_lost_reply_is_queryable_and_idempotent_within_the_authenticated_session() {
    use mcp::{Access, HttpSession};
    let mut l = Lab::new();
    let request = |id, name: &str, args: Value| json!({"id":id,"method":"tools/call","params":{"name":name,"arguments":args}});
    let write = |id, enabled| {
        request(
            id,
            "toggle_context_menu",
            json!({"id":ID,"enabled":enabled,"request_id":"test-00001"}),
        )
    };
    let query = request(
        10,
        "get_operation_result",
        json!({"request_id":"test-00001"}),
    );
    let session = HttpSession::new(Access::Standard);
    let call = |s: &HttpSession, l: &mut Lab, req: &Value| {
        s.handle(
            req,
            &mut l.r,
            &l.env,
            &mut l.s,
            &mut MemorySendToStore::default(),
            None,
        )
    };
    let result = |out: McpDispatchOutput| out.response.unwrap()["result"].clone();
    let schema = result(call(
        &session,
        &mut l,
        &json!({"id":0,"method":"tools/list"}),
    ));
    assert_eq!(schema["tools"].as_array().unwrap().len(), 30);
    let mut missing = write(1, false);
    missing["params"]["arguments"]
        .as_object_mut()
        .unwrap()
        .remove("request_id");
    assert_eq!(result(call(&session, &mut l, &missing))["isError"], true);
    let ro = HttpSession::new(Access::ReadOnly);
    assert_eq!(result(call(&ro, &mut l, &write(1, false)))["isError"], true);
    assert_eq!(result(call(&ro, &mut l, &query))["isError"], true);
    assert!(l.s.records.is_empty());
    let _lost = call(&session, &mut l, &write(2, false));
    let status = payload(result(session.query(&query).unwrap()));
    assert_eq!(status["status"], "finished");
    let again = call(&session, &mut l, &write(3, false));
    assert!(again.mutated_action.is_none());
    assert_eq!(again.response.as_ref().unwrap()["id"], 3);
    assert_eq!(result(again), status["result"]);
    assert_eq!(
        result(call(&session, &mut l, &write(4, true)))["isError"],
        true
    );
    assert_eq!(l.s.records.len(), 1);
    let other = HttpSession::new(Access::Advanced);
    assert_eq!(
        payload(result(other.query(&query).unwrap()))["status"],
        "unknown"
    );
    let plan = request(
        11,
        "preview_batch_operation",
        json!({"action":"enable","ids":[ID]}),
    );
    let token = payload(result(call(&session, &mut l, &plan)))["token"].clone();
    let apply = request(
        12,
        "apply_batch_operation",
        json!({"action":"enable","ids":[ID],"request_id":"apply-0001","token":token,"confirm":true}),
    );
    assert_eq!(result(call(&other, &mut l, &apply))["isError"], true);
    assert_eq!(result(call(&session, &mut l, &apply))["isError"], false);
    assert_eq!(l.s.records.len(), 2);
}
#[test]
fn public_mcp_defaults_never_advertise_or_run_writes() {
    let mut l = Lab::new();
    let tools = mcp_tool_definitions();
    assert_eq!(tools.as_array().unwrap().len(), 22);
    assert!(!tools
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["name"] == "toggle_context_menu"));
    let req = json!({"id":1,"method":"tools/call","params":{"name":"toggle_context_menu","arguments":{"id":ID,"enabled":false}}});
    let out = handle_mcp_request(
        &req,
        &mut l.r,
        &l.env,
        &mut l.s,
        &mut MemorySendToStore::default(),
    );
    assert_eq!(out.response.unwrap()["result"]["isError"], true);
    assert!(l.s.records.is_empty());
}
#[test]
fn expired_rule_delta_and_old_automatic_history_are_not_shortcuts() {
    let mut l = Lab::new();
    let id = batch_all(&mut l, Action::DisableAuto).unwrap().snapshot_id;
    for _ in 0..6 {
        batch_all(&mut l, Action::Notify).unwrap();
        batch_all(&mut l, Action::Auto).unwrap();
    }
    let s = l.s.load(&id).unwrap();
    assert!(s.expired(&l.s.guard));
    assert!(!s.undoable(&l.s.guard));
    assert!(undo(&mut l, &id).is_err());
    let mut l = Lab::new();
    l.arm(Policy::Auto);
    l.resurrect();
    let id = l.check(1).snapshots.remove(0);
    let mut auto = l.s.load(&id).unwrap();
    auto.origin = None;
    auto.identity = None;
    l.s.guard = Default::default();
    assert!(!auto.quick_undo(&l.s.guard));
    assert!(auto.archive_only());
}
#[test]
fn signed_file_journal_survives_reopen_and_joint_undo() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(snapshot::new_snapshot_id().0);
    let mut l = triple();
    let report = l.report();
    let ids: Vec<_> = report.entries.iter().map(|e| e.id.clone()).collect();
    let p = preview(&l.r, &l.s.guard, &report, Action::DisableAuto, &ids).unwrap();
    let mut store = FileSnapshotStore::new(root.clone());
    let id = MutationEngine::new(&mut l.r, &mut store)
        .apply_batch(&report, p.action, &ids, &p.token)
        .unwrap()
        .snapshot_id;
    assert_eq!(store.guard_book().unwrap().rules.len(), 3);
    l.r.fail_write_paths.insert(KEY.to_ascii_lowercase());
    assert!(MutationEngine::new(&mut l.r, &mut store)
        .rollback_snapshot(&id)
        .is_err());
    let mut fresh = FileSnapshotStore::new(root.clone());
    assert!(fresh.check_pending(None).is_err());
    assert!(fresh.load(&id).unwrap().pending());
    l.r.fail_write_paths.clear();
    MutationEngine::new(&mut l.r, &mut fresh)
        .rollback_snapshot(&id)
        .unwrap();
    assert!(fresh.guard_book().unwrap().rules.is_empty());
    assert!(fresh.check_pending(None).is_ok());
    assert_eq!(l.report().summary.disabled, 0);
    for r in fresh.list().unwrap() {
        for ext in ["json", "reg"] {
            std::fs::remove_file(root.join(format!("{}.{ext}", r.id))).unwrap();
        }
    }
    for f in ["pending-batch.dat", "guard-v1.dat"] {
        std::fs::remove_file(root.join(f)).unwrap()
    }
    std::fs::remove_dir(root).unwrap()
}
#[test]
fn http_query_while_writer_waits_does_not_queue_or_duplicate_the_write() {
    use mcp::{Access, HttpSession};
    use std::{sync::mpsc, time::Duration};
    // Block the real dispatcher at the first snapshot save. No timer or real registry needed.
    struct Paused {
        store: MemorySnapshotStore,
        entered: mpsc::Sender<()>,
        resume: mpsc::Receiver<()>,
    }
    impl SnapshotStore for Paused {
        fn save(&mut self, record: &mut SnapshotRecord) -> Result<(), MutationError> {
            self.entered.send(()).unwrap();
            self.resume.recv_timeout(Duration::from_secs(5)).unwrap();
            self.store.save(record)
        }
        fn list(&self) -> Result<Vec<SnapshotRecord>, MutationError> {
            self.store.list()
        }
        fn load(&self, id: &str) -> Result<SnapshotRecord, MutationError> {
            self.store.load(id)
        }
        fn update(&mut self, record: SnapshotRecord) -> Result<(), MutationError> {
            self.store.update(record)
        }
    }
    let session = HttpSession::new(Access::Standard);
    let write = json!({"id":1,"method":"tools/call","params":{"name":"toggle_context_menu","arguments":{"id":ID,"enabled":false,"request_id":"pause-0001"}}});
    let query = json!({"id":2,"method":"tools/call","params":{"name":"get_operation_result","arguments":{"request_id":"pause-0001"}}});
    let status = || {
        payload(session.query(&query).unwrap().response.unwrap()["result"].clone())["status"]
            .clone()
    };
    let (entered, ready) = mpsc::channel();
    let (go, resume) = mpsc::channel();
    let mut writer = Lab::new();
    let mut paused = Paused {
        store: writer.s,
        entered,
        resume,
    };
    std::thread::scope(|scope| {
        let pending = scope.spawn(|| {
            session.handle(
                &write,
                &mut writer.r,
                &writer.env,
                &mut paused,
                &mut MemorySendToStore::default(),
                None,
            )
        });
        ready.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(status(), "running");
        let mut retry = Lab::new();
        let duplicate = session.handle(
            &write,
            &mut retry.r,
            &retry.env,
            &mut retry.s,
            &mut MemorySendToStore::default(),
            None,
        );
        assert!(duplicate.mutated_action.is_none());
        assert!(retry.s.records.is_empty());
        go.send(()).unwrap();
        assert!(pending.join().unwrap().mutated_action.is_some());
    });
    assert_eq!(paused.store.records.len(), 1);
    assert_eq!(status(), "finished");
}

#[test]
fn http_full_session_refuses_new_writes_and_retains_the_oldest_receipt() {
    use mcp::{Access, HttpSession};
    let session = HttpSession::new(Access::Standard);
    let mut l = Lab::new();
    let mut toggle = |i: usize, enabled: bool| {
        let req = json!({"id":i,"method":"tools/call","params":{"name":"toggle_context_menu","arguments":{"id":ID,"enabled":enabled,"request_id":format!("full-{i:04}")}}});
        session.handle(
            &req,
            &mut l.r,
            &l.env,
            &mut l.s,
            &mut MemorySendToStore::default(),
            None,
        )
    };
    let first = toggle(0, false);
    assert!(first.mutated_action.is_some());
    for i in 1..512 {
        // A no-op against an already disabled menu also consumes a request id.
        toggle(i, false);
    }
    let refused = toggle(512, true);
    assert!(refused.response.unwrap()["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("limit reached"));
    let replay = toggle(0, false);
    assert_eq!(replay.response, first.response);
    assert!(replay.mutated_action.is_none());
    assert!(!l.first().status.is_enabled());
}

#[test]
fn catalog_is_only_a_hint_and_short_search_aliases_do_not_attribute_apps() {
    let mut e = Lab::new().first();
    for path in [
        r"C:\xl\Tool.exe",
        r"C:\wx\Tool.exe",
        r"C:\BaiduNetdiskFake\Tool.exe",
        r"C:\WinRAR\Git\tool.exe",
    ] {
        e.target_path = Some(path.into());
        assert!(!management::identify(&e).id.starts_with("product:"));
    }
    e.target_path = Some(r"C:\Apps\Microsoft VS Code\Code.exe".into());
    assert_eq!(management::identify(&e).id, "product:vscode");
    e.target_path = Some(r"C:\Apps\Huorong\Hips.exe".into());
    assert!(governance::hint(&management::identify(&e).id).sensitive);
}

#[test]
fn labels_and_samples_are_bounded_evidence_never_proof() {
    use governance::*;
    let mut l = Lab::new();
    l.disable();
    let mut report = l.report();
    report.entries[0].display_name = "上传到百度网盘".into();
    let index = Index::new(&report);
    assert_eq!(
        index.resolve(" 上传到百度网盘（&A）…\tCtrl+A").status,
        "exact"
    );
    assert_eq!(index.resolve("百度").status, "partial");
    assert_eq!(index.resolve("不存在").status, "unmatched");
    let sample = Observation::capture(false, &["other".into()]);
    let cache = Observation::capture(true, &["上传到百度网盘(A)".into()]);
    let x = index.explain(&report.entries[0], &l.s.guard, Some(&sample), Some(&cache));
    assert_eq!(x["reason"], "cache");
    assert_eq!(x["modern_visibility"], "unknown");
    assert_eq!(x["classic_match"], false);
    assert_eq!(x["cache_match"], true);
    assert_eq!(
        index.explain(&report.entries[0], &l.s.guard, None, Some(&sample))["reason"],
        "disabled"
    );
    let mut e = report.entries[0].clone();
    e.id = "another".into();
    report.entries.push(e);
    assert_eq!(
        Index::new(&report).resolve("上传到百度网盘").status,
        "ambiguous"
    );
}

#[test]
fn migration_needs_a_disabled_unambiguous_live_target_and_one_confirmation() {
    use guard::transfer::*;
    let mut l = Lab::new();
    l.arm(Policy::Auto);
    l.r.set_string(
        Hkcr,
        &format!(r"{KEY}\command"),
        "",
        r#""C:\Apps\Sync.exe" /new "%1""#,
    );
    let intent = Intent::Move {
        from: ID.into(),
        to: ID.into(),
    };
    let old = l.s.guard.rules.clone();
    let p = preview(&l.r, &l.s.guard, &l.report(), &intent).unwrap();
    assert!(p.change.unwrap().evidence.contains(&"id"));
    l.resurrect();
    assert!(apply(&mut l.r, &mut l.s, &intent, &p.token).is_err());
    assert_eq!(old, l.s.guard.rules);
    l.disable();
    let p = preview(&l.r, &l.s.guard, &l.report(), &intent).unwrap();
    let s = apply(&mut l.r, &mut l.s, &intent, &p.token).unwrap();
    assert_ne!(old, l.s.guard.rules);
    undo(&mut l, &s.snapshot_id).unwrap();
    assert_eq!(old, l.s.guard.rules);
    assert!(apply(&mut l.r, &mut l.s, &intent, &p.token).is_err());
}
#[test]
fn app_guard_stats_ignore_unrelated_events_and_expired_data() {
    let mut l = Lab::new();
    l.arm(Policy::Auto);
    l.resurrect();
    l.check(4);
    assert_eq!(
        guard::transfer::stats(&l.report(), &l.s.guard, 7, 8)[0].reblocked,
        1
    );
    assert!(guard::transfer::stats(&l.report(), &l.s.guard, 7, 8 + 8 * 86400).is_empty());
}

#[test]
fn untrusted_rule_archive_roundtrips_only_through_new_local_identity() {
    use guard::transfer::*;
    let mut l = Lab::new();
    l.arm(Policy::Auto);
    let bytes = export(&l.s.guard, &[]).unwrap();
    let text = std::str::from_utf8(&bytes).unwrap();
    assert!(!text.contains("command") && !text.contains("Sync.exe"));
    assert!(parse(&vec![b' '; 1024 * 1024 + 1]).is_err());
    let intent = parse(&bytes).unwrap();
    let mut bad: Value = serde_json::from_slice(&bytes).unwrap();
    let row = bad["rules"][0].clone();
    bad["rules"][0]["command"] = json!("unsafe");
    assert!(parse(&serde_json::to_vec(&bad).unwrap()).is_err());
    bad["rules"] = json!([row, row]);
    assert!(parse(&serde_json::to_vec(&bad).unwrap()).is_err());
    assert_eq!(
        preview(&l.r, &l.s.guard, &l.report(), &intent)
            .unwrap()
            .lines[0]
            .status,
        "duplicate"
    );
    l.s.guard = Default::default();
    let p = preview(&l.r, &l.s.guard, &l.report(), &intent).unwrap();
    assert_eq!(p.ready, 1);
    let done = apply(&mut l.r, &mut l.s, &intent, &p.token).unwrap();
    assert_eq!(l.s.guard.rules.len(), 1);
    undo(&mut l, &done.snapshot_id).unwrap();
    assert!(l.s.guard.rules.is_empty());
    assert!(apply(&mut l.r, &mut l.s, &intent, &p.token).is_err());
    l.r.set_string(
        Hkcr,
        &format!(r"{KEY}\command"),
        "",
        r#""C:\Apps\Sync.exe" /other"#,
    );
    assert_eq!(
        preview(&l.r, &l.s.guard, &l.report(), &intent)
            .unwrap()
            .lines[0]
            .status,
        "changed"
    );
    l.resurrect();
    assert_eq!(
        preview(&l.r, &l.s.guard, &l.report(), &intent)
            .unwrap()
            .ready,
        0
    );
}
#[test]
fn suggestions_preserve_developer_tools_and_never_preselect() {
    use governance::*;
    let mut r = Lab::new().report();
    r.entries[0].target_path = Some(r"C:\Apps\Git\git.exe".into());
    let b = guard::GuardBook::default();
    assert!(suggestions(&r, &b, Profile::Developer).is_empty());
    assert!(!suggestions(&r, &b, Profile::Minimal)[0].selected);
    r.entries[0].protection = ProtectionLevel::SystemCritical;
    assert!(suggestions(&r, &b, Profile::Minimal).is_empty());
}
#[test]
fn upgrade_copy_excludes_bearer_and_refuses_corrupt_reg() {
    let data = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(snapshot::new_snapshot_id().0);
    let mut store = FileSnapshotStore::new(data.join("backups"));
    let mut l = Lab::new();
    let e = l.first();
    let snap = MutationEngine::new(&mut l.r, &mut store)
        .disable_entry(&e)
        .unwrap();
    let c = AppConfig {
        mcp_auth_token: "do-not-copy-test".into(),
        mcp_enabled: true,
        ..Default::default()
    };
    c.save(&data).unwrap();
    let copy = upgrade::prepare(&store).unwrap();
    assert!(copy.join("complete.json").exists());
    let cfg = AppConfig::load_or_default(&copy);
    assert!(!cfg.mcp_enabled && cfg.mcp_auth_token.is_empty());
    let path = store
        .backups_dir()
        .join(format!("{}.reg", snap.snapshot_id));
    std::fs::write(path, b"invalid").unwrap();
    assert!(store.upgrade_status().is_err());
    assert!(upgrade::prepare(&store).is_err());
}

#[test]
fn suggestion_sessions_never_change_state_and_only_accept_one_bounded_list() {
    use mcp::{Access, HttpSession};
    let mut l = Lab::new();
    let mut call = |s: &HttpSession, name: &str, args: Value| {
        let raw = json!({"id":1,"method":"tools/call","params":{"name":name,"arguments":args}});
        let result = s.handle(
            &raw,
            &mut l.r,
            &l.env,
            &mut l.s,
            &mut MemorySendToStore::default(),
            None,
        );
        assert!(result.mutated_action.is_none());
        result.response.unwrap()["result"].clone()
    };
    let submit = "submit_cleanup_proposal";
    let req = json!({"request_id":"pending-1","ids":[ID]});
    let ro = HttpSession::new(Access::ReadOnly);
    let q = HttpSession::new(Access::Suggest);
    assert_eq!(call(&ro, submit, req.clone())["isError"], true);
    for ids in [
        json!([]),
        json!(vec![ID; 65]),
        json!([ID, ID]),
        json!(["missing"]),
    ] {
        assert_eq!(
            call(&q, submit, json!({"ids":ids,"request_id":"pending-1"}))["isError"],
            true
        )
    }
    assert!(q.proposal().is_none());
    assert_eq!(call(&q, submit, req.clone())["isError"], false);
    assert_eq!(call(&q, submit, req.clone())["isError"], false);
    assert_eq!(
        call(&q, submit, json!({"ids":[ID],"request_id":"pending-2"}))["isError"],
        true
    );
    assert_eq!(
        call(
            &q,
            "toggle_context_menu",
            json!({"request_id":"toggle-01","id":ID,"enabled":false})
        )["isError"],
        true
    );
    assert_eq!(q.proposal().unwrap().ids, vec![ID]);
    q.dismiss("pending-1");
    assert!(q.proposal().is_none());
    assert_eq!(call(&q, submit, req)["isError"], true);
    assert!(l.s.records.is_empty() && l.first().status.is_enabled());
}
#[test]
fn all_new_query_tools_and_migration_confirmation_are_consistent() {
    let mut l = Lab::new();
    for (name, args) in [
        ("resolve_menu_labels", json!({"labels":["SyncMenu(A)"]})),
        ("explain_menu_visibility", json!({"id":ID})),
        ("get_cleanup_suggestions", json!({"profile":"minimal"})),
        ("get_app_guard_stats", json!({"days":30})),
        ("find_guard_replacements", json!({})),
        ("get_upgrade_readiness", json!({})),
    ] {
        let v = l.mcp(name, args);
        assert_eq!(v["isError"], false, "{name}: {v}");
    }
    assert!(l.s.records.is_empty());
    l.arm(Policy::Notify);
    l.r.set_string(
        Hkcr,
        &format!(r"{KEY}\command"),
        "",
        r#""C:\Apps\Sync.exe" /changed"#,
    );
    let p = payload(l.mcp("preview_guard_migration", json!({"from":ID,"to":ID})));
    let mut a = json!({"from":ID,"to":ID,"token":p["token"],"confirm":false});
    assert_eq!(l.mcp("apply_guard_migration", a.clone())["isError"], true);
    a["confirm"] = json!(true);
    assert_eq!(l.mcp("apply_guard_migration", a.clone())["isError"], false);
    assert_eq!(l.mcp("apply_guard_migration", a)["isError"], true);
}

#[test]
fn archive_review_excludes_current_guard_pins_and_notes() {
    let mut lab = Lab::new();
    let id = lab.disable();
    let mut r = lab.s.load(&id).unwrap();
    let mut h = management::History::default();
    let now = r.created_unix_secs + 30 * 86400;
    r.origin = Some("manual".into());
    assert!(!h.archive_candidate(&r, &lab.s.guard, now));
    r.rolled_back = true;
    assert!(!h.archive_candidate(&r, &lab.s.guard, now - 1));
    assert!(h.archive_candidate(&r, &lab.s.guard, now));
    h.pinned.insert(id.clone());
    let h: management::History = serde_json::from_slice(&serde_json::to_vec(&h).unwrap()).unwrap();
    assert!(!h.archive_candidate(&r, &lab.s.guard, now));
    let mut h: management::History = serde_json::from_str("{}").unwrap();
    h.notes.insert(id, "keep".into());
    assert!(!h.archive_candidate(&r, &lab.s.guard, now));
    h.notes.clear();
    r.origin = Some("guard".into());
    assert!(!h.archive_candidate(&r, &lab.s.guard, now));
}
#[test]
fn replacement_preview_rejects_reused_ids_unsafe_peers_and_temporary_passes() {
    use guard::transfer::*;
    let mut lab = Lab::new();
    lab.arm(Policy::Notify);
    lab.r.set_string(
        Hkcr,
        &format!(r"{KEY}\command"),
        "",
        r#""C:\Apps\Sync.exe" /replacement"#,
    );
    let mut report = lab.report();
    let b = &lab.s.guard;
    assert_eq!(candidates(&lab.r, b, &report, None).unwrap().len(), 1);
    let mut allowed = b.clone();
    allowed.rules[0].until = Some(1);
    assert!(candidates(&lab.r, &allowed, &report, None)
        .unwrap()
        .is_empty());
    report.entries.push(report.entries[0].clone());
    assert!(candidates(&lab.r, b, &report, None).unwrap().is_empty());
    report.entries.pop();
    report.entries[0].protection = ProtectionLevel::SystemCritical;
    assert!(candidates(&lab.r, b, &report, None).unwrap().is_empty());
}
#[test]
fn governance_query_malformed_input_cannot_create_writes() {
    let mut lab = Lab::new();
    for (name, args) in [
        ("get_app_guard_stats", json!({"days":31})),
        ("get_cleanup_suggestions", json!({"profile":"force"})),
        ("resolve_menu_labels", json!({"labels":["  "]})),
        ("resolve_menu_labels", json!({"labels":["x".repeat(257)]})),
        ("resolve_menu_labels", json!({"labels":vec!["abc";65]})),
        (
            "explain_menu_visibility",
            json!({"id":lab.first().id,"sample":"arbitrary"}),
        ),
        ("get_upgrade_readiness", json!({"path":"elsewhere"})),
        (
            "apply_guard_migration",
            json!({"from":"a","to":"b","token":"x","confirm":false}),
        ),
    ] {
        assert_eq!(lab.mcp(name, args)["isError"], true, "{name}")
    }
    assert!(lab.s.list().unwrap().is_empty());
    assert!(lab.s.guard.rules.is_empty());
}
#[cfg(windows)]
#[test]
fn import_and_upgrade_copy_reject_multiple_links() {
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(snapshot::new_snapshot_id().0);
    let store = FileSnapshotStore::new(dir.join("backups"));
    std::fs::create_dir_all(store.backups_dir()).unwrap();
    let mut l = Lab::new();
    l.arm(Policy::Auto);
    let f = upgrade::export_file(&store, &[]);
    assert!(f.is_err());
    let file = store.backups_dir().join("guard-import.frcm");
    std::fs::write(&file, guard::transfer::export(&l.s.guard, &[]).unwrap()).unwrap();
    assert!(upgrade::import_file(&store).is_ok());
    std::fs::hard_link(&file, dir.join("other")).unwrap();
    assert!(upgrade::import_file(&store).is_err());
    AppConfig::default().save(&dir).unwrap();
    std::fs::hard_link(dir.join("config.json"), dir.join("linked")).unwrap();
    assert!(upgrade::prepare(&store).is_err());
    assert!(std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .all(|x| !x.path().join("complete.json").exists()));
}

#[test]
fn moved_verb_has_no_automatic_authority_and_joint_undo_restores_old_rule() {
    use guard::transfer::*;
    let mut l = Lab::new();
    l.arm(Policy::Auto);
    l.s.guard.rules[0].count = 7;
    let old = l.s.guard.rules.clone();
    l.r.delete_key_tree(Hkcr, KEY).unwrap();
    let path = r"*\shell\NewSync";
    l.r.set_string(Hkcr, path, "", "SyncMenu");
    l.r.set_string(
        Hkcr,
        &format!(r"{path}\command"),
        "",
        r#""C:\Apps\Sync.exe" "%1""#,
    );
    l.check(40);
    assert!(l.first().status.is_enabled());
    let c = candidates(&l.r, &l.s.guard, &l.report(), None)
        .unwrap()
        .remove(0);
    assert_ne!(c.from, c.to);
    let intent = Intent::Move {
        from: c.from,
        to: c.to.clone(),
    };
    assert!(preview(&l.r, &l.s.guard, &l.report(), &intent).is_err());
    l.disable();
    let p = preview(&l.r, &l.s.guard, &l.report(), &intent).unwrap();
    let done = apply(&mut l.r, &mut l.s, &intent, &p.token).unwrap();
    assert_eq!(l.s.guard.rules[0].id, c.to);
    assert_eq!(l.s.guard.rules[0].count, 7);
    undo(&mut l, &done.snapshot_id).unwrap();
    assert_eq!(l.s.guard.rules[0].id, old[0].id);
    assert_eq!(l.s.guard.rules[0].count, 7);
    assert!(!l.first().status.is_enabled());
}

#[test]
fn proposal_ids_and_write_ids_cannot_be_reused_across_tools() {
    let mut l = Lab::new();
    let s = mcp::HttpSession::new(mcp::Access::Standard);
    let mut call = |name: &str, args: Value| {
        s.handle(
            &json!({"id":1,"method":"tools/call","params":{"name":name,"arguments":args}}),
            &mut l.r,
            &l.env,
            &mut l.s,
            &mut MemorySendToStore::default(),
            None,
        )
        .response
        .unwrap()["result"]["isError"]
            .clone()
    };
    let a = json!({"request_id":"pending-01","ids":[ID]});
    assert_eq!(call("submit_cleanup_proposal", a), false);
    assert_eq!(
        call(
            "toggle_context_menu",
            json!({"request_id":"pending-01","id":ID,"enabled":false})
        ),
        true
    );
    s.dismiss("pending-01");
    assert_eq!(
        call(
            "toggle_context_menu",
            json!({"request_id":"applied-01","id":"missing","enabled":false})
        ),
        true
    );
    assert_eq!(
        call(
            "submit_cleanup_proposal",
            json!({"request_id":"applied-01","ids":[ID]})
        ),
        true
    );
    assert!(s.proposal().is_none());
    assert!(l.s.records.is_empty());
}
