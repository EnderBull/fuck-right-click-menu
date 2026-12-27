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
        handle_mcp_request(
            &req,
            &mut self.r,
            &self.env,
            &mut self.s,
            &mut MemorySendToStore::default(),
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
