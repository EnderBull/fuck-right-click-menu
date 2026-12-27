use crate::manifest::{parse_appx_context_menus, parse_appx_logo_path};
use crate::model::{
    ItemStatus, MenuEntry, MenuKind, MenuScope, ProtectionLevel, RegistryHive, ScanReport,
    ScanSummary,
};
use crate::protection::{classify_protection, normalize_clsid};
use crate::registry::{RegistryView, SystemEnvView};
use std::collections::{BTreeMap, BTreeSet};

const WIN11_CLASSIC_OVERRIDE_PATH: &str =
    r"Software\Classes\CLSID\{86ca1aa0-34aa-4e8b-a509-50c905bae2a2}\InprocServer32";

const BLOCKED_EXTENSIONS_PATH: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Shell Extensions\Blocked";

/// Stable source value for classic system entries in scan reports and presets.
pub const WINDOWS_SYSTEM_SOURCE: &str = "Windows 系统";

const CLASSIC_SCOPES: &[(MenuScope, &str)] = &[
    (MenuScope::AllFiles, "*"),
    (MenuScope::AllFiles, "AllFilesystemObjects"),
    (MenuScope::Directory, "Directory"),
    (MenuScope::DirectoryBackground, r"Directory\Background"),
    (MenuScope::Folder, "Folder"),
    (MenuScope::Drive, "Drive"),
    (MenuScope::DesktopBackground, "DesktopBackground"),
];

pub(crate) const LIBRARY_PATH: &str = r"Folder\shellex\ContextMenuHandlers\Library Location";
pub(crate) const LIBRARY_CLSID: &str = "{3DAD6C5D-2167-4CAE-9914-F99E41C12CFA}";

pub(crate) fn association(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "image" | "audio" | "video" | "document" | "text" | "compressed" | "system"
    ) || (name.starts_with('.')
        && (2..=33).contains(&name.len())
        && name[1..]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
}

fn scope_id(scope: MenuScope, base: &str) -> String {
    if scope == MenuScope::AllFiles && base != "*" {
        format!("file:assoc:{}", base.to_ascii_lowercase())
    } else {
        scope.as_str().to_owned()
    }
}

// Keep evidence before deduplication. Different handler names can share a
// class, and a corroborating registration may be scanned after its alias.
struct ClassicBlocks<'a> {
    blocked: &'a BTreeSet<String>,
    registrations: BTreeMap<(String, String), Vec<String>>,
}

pub struct ContextMenuScanner<'a, R: RegistryView, E: SystemEnvView> {
    reg: &'a R,
    env: &'a E,
}

impl<'a, R: RegistryView, E: SystemEnvView> ContextMenuScanner<'a, R, E> {
    pub fn new(reg: &'a R, env: &'a E) -> Self {
        Self { reg, env }
    }

    pub fn scan_all(&self) -> ScanReport {
        let blocked_clsids = self.collect_blocked_clsids();
        let win11_classic_menu_enabled = self.is_win11_classic_menu_enabled();

        let mut entries = Vec::new();
        let mut seen_ids = BTreeSet::new();
        let mut classic = ClassicBlocks {
            blocked: &blocked_clsids,
            registrations: BTreeMap::new(),
        };

        for (scope, base) in CLASSIC_SCOPES {
            self.scan_classic_shell(*scope, base, &mut entries, &mut seen_ids);
            self.scan_classic_shellex(*scope, base, &mut classic, &mut entries, &mut seen_ids);
        }

        let mut types = self
            .reg
            .subkeys(RegistryHive::Hkcr, "SystemFileAssociations");
        types.sort_by_key(|s| s.to_ascii_lowercase());
        for name in types.iter().filter(|s| association(s)) {
            let base = format!(r"SystemFileAssociations\{name}");
            self.scan_classic_shell(MenuScope::AllFiles, &base, &mut entries, &mut seen_ids);
            self.scan_classic_shellex(
                MenuScope::AllFiles,
                &base,
                &mut classic,
                &mut entries,
                &mut seen_ids,
            );
        }
        self.mark_shared_blocks(&classic, &mut entries);
        self.scan_win11_modern(&blocked_clsids, &mut entries, &mut seen_ids);
        self.scan_shell_new(&mut entries, &mut seen_ids);
        self.scan_send_to(&mut entries, &mut seen_ids);

        entries.sort_by(|a, b| {
            a.scope
                .cmp(&b.scope)
                .then_with(|| a.protection.cmp(&b.protection))
                .then_with(|| {
                    a.display_name
                        .to_ascii_lowercase()
                        .cmp(&b.display_name.to_ascii_lowercase())
                })
                .then_with(|| a.id.cmp(&b.id))
        });

        let summary = build_summary(&entries, blocked_clsids.len(), win11_classic_menu_enabled);
        ScanReport { summary, entries }
    }

    fn collect_blocked_clsids(&self) -> BTreeSet<String> {
        let mut blocked = BTreeSet::new();
        for hive in [RegistryHive::Hkcu, RegistryHive::Hklm] {
            for name in self.reg.value_names(hive, BLOCKED_EXTENSIONS_PATH) {
                if let Some(clsid) = normalize_clsid(&name) {
                    blocked.insert(clsid);
                }
            }
        }
        blocked
    }

    fn is_win11_classic_menu_enabled(&self) -> bool {
        if !self
            .reg
            .key_exists(RegistryHive::Hkcu, WIN11_CLASSIC_OVERRIDE_PATH)
        {
            return false;
        }
        matches!(
            self.reg
                .value_string(RegistryHive::Hkcu, WIN11_CLASSIC_OVERRIDE_PATH, ""),
            Some(ref s) if s.is_empty()
        )
    }

    fn scan_classic_shell(
        &self,
        scope: MenuScope,
        base: &str,
        entries: &mut Vec<MenuEntry>,
        seen_ids: &mut BTreeSet<String>,
    ) {
        let shell_root = format!(r"{base}\shell");
        for subkey in self.reg.subkeys(RegistryHive::Hkcr, &shell_root) {
            let item_path = format!(r"{shell_root}\{subkey}");
            let id = format!(
                "classic_shell:{}:{}",
                scope_id(scope, base),
                subkey.to_ascii_lowercase()
            );
            if !seen_ids.insert(id.clone()) {
                continue;
            }

            let mui_verb = self
                .reg
                .value_string(RegistryHive::Hkcr, &item_path, "MUIVerb");
            let default_val = self.reg.value_string(RegistryHive::Hkcr, &item_path, "");
            let icon_location = self
                .reg
                .value_string(RegistryHive::Hkcr, &item_path, "Icon");
            let legacy_disable =
                self.reg
                    .value_exists(RegistryHive::Hkcr, &item_path, "LegacyDisable");
            let programmatic_only =
                self.reg
                    .value_exists(RegistryHive::Hkcr, &item_path, "ProgrammaticAccessOnly");
            let extended_shift_only =
                self.reg
                    .value_exists(RegistryHive::Hkcr, &item_path, "Extended");
            let position = self
                .reg
                .value_string(RegistryHive::Hkcr, &item_path, "Position")
                .filter(|s| !s.trim().is_empty());

            let command_path = format!(r"{item_path}\command");
            let command = self
                .reg
                .value_string(RegistryHive::Hkcr, &command_path, "")
                .filter(|s| !s.trim().is_empty());

            let delegate_clsid = self
                .reg
                .value_string(RegistryHive::Hkcr, &command_path, "DelegateExecute")
                .or_else(|| {
                    self.reg
                        .value_string(RegistryHive::Hkcr, &item_path, "ExplorerCommandHandler")
                })
                .and_then(|s| normalize_clsid(&s));

            let has_subcommands =
                self.reg
                    .value_exists(RegistryHive::Hkcr, &item_path, "SubCommands")
                    || self
                        .reg
                        .key_exists(RegistryHive::Hkcr, &format!(r"{item_path}\shell"));

            // Skip empty placeholder keys that have neither command nor delegate nor subcommands
            if command.is_none() && delegate_clsid.is_none() && !has_subcommands {
                continue;
            }

            let target_path = command
                .as_deref()
                .and_then(|cmd| self.resolve_command_target(cmd))
                .or_else(|| {
                    delegate_clsid
                        .as_deref()
                        .and_then(|clsid| self.resolve_clsid_binary(clsid))
                });

            let target_exists = target_path.as_deref().map(|p| self.env.path_exists(p));
            let is_dead_entry = matches!(target_exists, Some(false));

            let display_name =
                self.resolve_display_name(mui_verb.as_deref().or(default_val.as_deref()), &subkey);

            let status = if legacy_disable {
                ItemStatus::DisabledByLegacyFlag
            } else if programmatic_only {
                ItemStatus::DisabledByProgrammaticOnly
            } else if is_dead_entry {
                ItemStatus::InvalidTarget
            } else {
                ItemStatus::Enabled
            };

            let (protection, protection_reason) = classify_protection(
                MenuKind::ClassicShell,
                &subkey,
                delegate_clsid.as_deref(),
                target_path.as_deref(),
                None,
            );

            let source_app =
                infer_source_app(target_path.as_deref(), None, protection, &display_name);

            entries.push(MenuEntry {
                id,
                display_name,
                raw_name: subkey,
                source_app,
                scope,
                kind: MenuKind::ClassicShell,
                status,
                protection,
                protection_reason,
                registry_hive: Some(RegistryHive::Hkcr),
                registry_path: format!(r"HKCR\{item_path}"),
                command,
                icon_location,
                clsid: delegate_clsid,
                package_full_name: None,
                item_type_filter: Some(base.to_string()),
                extended_shift_only,
                position,
                target_path,
                reference_class: None,
                target_exists,
                is_dead_entry,
            });
        }
    }

    fn scan_classic_shellex(
        &self,
        scope: MenuScope,
        base: &str,
        classic: &mut ClassicBlocks<'_>,
        entries: &mut Vec<MenuEntry>,
        seen_ids: &mut BTreeSet<String>,
    ) {
        let handlers_root = format!(r"{base}\shellex\ContextMenuHandlers");
        for subkey in self.reg.subkeys(RegistryHive::Hkcr, &handlers_root) {
            let item_path = format!(r"{handlers_root}\{subkey}");
            let default_val = self.reg.value_string(RegistryHive::Hkcr, &item_path, "");

            // CLSID can be either the subkey name itself or its (Default) value
            let clsid = default_val
                .as_deref()
                .and_then(normalize_clsid)
                .or_else(|| normalize_clsid(&subkey));

            // Recover only an exact machine registration when a user value has a stray
            // trailing dash. Never turn arbitrary malformed strings into block targets.
            let mut shadow = false;
            let clsid = clsid.or_else(|| {
                let raw = default_val.as_deref()?;
                let key = format!(r"Software\Classes\{item_path}");
                let actual =
                    normalize_clsid(&self.reg.value_string(RegistryHive::Hklm, &key, "")?)?;
                if raw.is_empty()
                    && item_path.eq_ignore_ascii_case(LIBRARY_PATH)
                    && actual == LIBRARY_CLSID
                    && self
                        .reg
                        .value_string(RegistryHive::Hkcu, &key, "")
                        .as_deref()
                        == Some("")
                {
                    shadow = true;
                    return Some(actual);
                }
                (raw.eq_ignore_ascii_case(&actual.replace('}', "-}"))
                    && self.reg.key_exists(
                        RegistryHive::Hkcr,
                        &format!(r"CLSID\{actual}\InprocServer32"),
                    ))
                .then_some(actual)
            });
            let blocked_class = clsid.as_ref().filter(|c| classic.blocked.contains(*c));
            let is_blocked = shadow || blocked_class.is_some();
            // Index registrations independent of their current block state.
            if let Some(class) = &clsid {
                classic
                    .registrations
                    .entry((subkey.to_ascii_lowercase(), class.clone()))
                    .or_default()
                    .push(format!(r"Software\Classes\{item_path}"));
            }
            let dedup_key = clsid.as_deref().unwrap_or(&subkey).to_ascii_lowercase();
            // A COM block acts on the class, regardless of file type. Preserve
            // old file IDs, aggregate its filters and avoid duplicate toggles.
            let id = format!(
                "classic_com:{}:{dedup_key}",
                if clsid.is_some() {
                    scope.as_str().into()
                } else {
                    scope_id(scope, base)
                }
            );
            if !seen_ids.insert(id.clone()) {
                if let Some(filter) = entries
                    .iter_mut()
                    .find(|e| e.id == id)
                    .and_then(|e| e.item_type_filter.as_mut())
                {
                    if !filter.split(", ").any(|f| f.eq_ignore_ascii_case(base)) {
                        filter.push_str(", ");
                        filter.push_str(base);
                    }
                }
                continue;
            }

            let clsid_label = clsid.as_deref().and_then(|c| {
                self.reg
                    .value_string(RegistryHive::Hkcr, &format!(r"CLSID\{c}"), "")
                    .filter(|s| !s.trim().is_empty())
            });

            let raw_label = if normalize_clsid(&subkey).is_some() {
                clsid_label.as_deref().unwrap_or(&subkey)
            } else {
                &subkey
            };
            let display_name = self.resolve_display_name(Some(raw_label), &subkey);

            let target_path = clsid.as_deref().and_then(|c| self.resolve_clsid_binary(c));
            let icon_location = clsid.as_deref().and_then(|c| {
                self.reg
                    .value_string(RegistryHive::Hkcr, &format!(r"CLSID\{c}\DefaultIcon"), "")
                    .filter(|s| !s.trim().is_empty())
            });
            let target_exists = target_path.as_deref().map(|p| self.env.path_exists(p));
            let is_dead_entry = matches!(target_exists, Some(false));

            let status = if is_blocked {
                ItemStatus::DisabledByBlockedClsid
            } else if is_dead_entry {
                ItemStatus::InvalidTarget
            } else {
                ItemStatus::Enabled
            };

            let (protection, protection_reason) = classify_protection(
                MenuKind::ClassicCom,
                &subkey,
                clsid.as_deref(),
                target_path.as_deref(),
                None,
            );

            let source_app = infer_source_app(
                target_path.as_deref(),
                None,
                protection,
                clsid_label.as_deref().unwrap_or(&display_name),
            );

            entries.push(MenuEntry {
                id,
                display_name,
                raw_name: subkey,
                source_app,
                scope,
                kind: MenuKind::ClassicCom,
                status,
                protection,
                protection_reason,
                registry_hive: Some(RegistryHive::Hkcr),
                registry_path: format!(r"HKCR\{item_path}"),
                command: None,
                icon_location,
                clsid,
                package_full_name: None,
                item_type_filter: Some(base.to_string()),
                extended_shift_only: false,
                position: None,
                target_path,
                reference_class: None,
                target_exists,
                is_dead_entry,
            });
        }
    }

    // This inference is display-only. Keep the old ID, no CLSID and no
    // executable target so guards, probes and mutations cannot act on a guess.
    fn mark_shared_blocks(&self, classic: &ClassicBlocks<'_>, entries: &mut [MenuEntry]) {
        if classic.registrations.is_empty() {
            return;
        }
        for entry in entries.iter_mut().filter(|e| {
            e.kind == MenuKind::ClassicCom
                && e.clsid.is_none()
                && e.protection != ProtectionLevel::SystemCritical
        }) {
            let Some(path) = entry.registry_path.strip_prefix(r"HKCR\") else {
                continue;
            };
            let Some(raw) = self.reg.value_string(RegistryHive::Hkcr, path, "") else {
                continue;
            };
            let Some(class) = raw
                .strip_prefix('{')
                .and_then(|s| s.strip_suffix("-}"))
                .filter(|s| s.len() == 36)
                .and_then(normalize_clsid)
            else {
                continue;
            };
            let Some(peers) = classic
                .registrations
                .get(&(entry.raw_name.to_ascii_lowercase(), class.clone()))
            else {
                continue;
            };
            // A normalized lookalike among the value names is insufficient.
            let blocked = [RegistryHive::Hkcu, RegistryHive::Hklm]
                .iter()
                .any(|&hive| self.reg.value_exists(hive, BLOCKED_EXTENSIONS_PATH, &class));
            // Both views must agree on the malformed value. A separate machine
            // registration must contain exactly the corresponding valid GUID.
            let machine = format!(r"Software\Classes\{path}");
            if !self
                .reg
                .value_string(RegistryHive::Hklm, &machine, "")
                .is_some_and(|s| s.eq_ignore_ascii_case(&raw))
                || !peers.iter().any(|key| {
                    self.reg
                        .value_string(RegistryHive::Hklm, key, "")
                        .is_some_and(|s| s.eq_ignore_ascii_case(&class))
                })
            {
                continue;
            }
            let server = format!(r"CLSID\{class}\InprocServer32");
            if self
                .reg
                .value_string(RegistryHive::Hkcr, &server, "")
                .and_then(|s| self.resolve_command_target(&s))
                .is_some_and(|p| self.env.path_exists(&p))
            {
                entry.reference_class = Some(class);
                if !blocked {
                    continue;
                }
                entry.status = ItemStatus::DisabledByBlockedClsid;
                entry.protection_reason = Some(crate::protection::SHARED_BLOCK_REASON.into());
            }
        }
    }

    fn scan_win11_modern(
        &self,
        blocked_clsids: &BTreeSet<String>,
        entries: &mut Vec<MenuEntry>,
        seen_ids: &mut BTreeSet<String>,
    ) {
        let packages = self.reg.subkeys(RegistryHive::Hkcr, r"PackagedCom\Package");

        for pkg in packages {
            let repo_path = format!(
                r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages\{pkg}"
            );
            let external_root =
                self.reg
                    .value_string(RegistryHive::Hkcu, &repo_path, "PackageRootFolder");
            let all_user_manifest = self.reg.value_string(
                RegistryHive::Hklm,
                &format!(
                    r"SOFTWARE\Microsoft\Windows\CurrentVersion\Appx\AppxAllUserStore\Applications\{pkg}"
                ),
                "Path",
            );
            let windows_apps_root = self
                .env
                .expand_env_vars(&format!(r"%ProgramFiles%\WindowsApps\{pkg}"));

            let mut manifest_candidates = Vec::new();
            if let Some(ref root) = external_root {
                manifest_candidates
                    .push(format!(r"{}\AppxManifest.xml", root.trim_end_matches('\\')));
            }
            if let Some(ref path) = all_user_manifest {
                manifest_candidates.push(path.clone());
            }
            manifest_candidates.push(format!(
                r"{}\AppxManifest.xml",
                windows_apps_root.trim_end_matches('\\')
            ));

            let Some(manifest_xml) = manifest_candidates
                .iter()
                .find_map(|p| self.env.read_text_file(p))
            else {
                continue;
            };

            let dll_base_folder = external_root.as_deref().unwrap_or(&windows_apps_root);
            let pkg_logo_path = parse_appx_logo_path(&manifest_xml).and_then(|rel| {
                self.resolve_appx_logo_file(&rel, dll_base_folder, &windows_apps_root)
            });

            let verbs = parse_appx_context_menus(&manifest_xml);
            if verbs.is_empty() {
                continue;
            }

            let raw_pkg_display = self
                .reg
                .value_string(RegistryHive::Hkcu, &repo_path, "DisplayName")
                .unwrap_or_else(|| clean_package_name(&pkg));
            let resolved_pkg_name = self.resolve_appx_display_name(&pkg, &raw_pkg_display);
            let pkg_display_name = if resolved_pkg_name.starts_with("@{")
                || resolved_pkg_name.starts_with("ms-resource:")
            {
                clean_package_name(&pkg)
            } else {
                resolved_pkg_name
            };

            // Group verbs by CLSID so extensions registered for 20+ image types
            // appear as one clean actionable entry instead of 20 duplicates.
            let mut grouped: BTreeMap<String, (String, BTreeSet<String>)> = BTreeMap::new();
            for verb in verbs {
                let entry = grouped
                    .entry(verb.clsid)
                    .or_insert_with(|| (verb.verb_id.clone(), BTreeSet::new()));
                if entry.0.is_empty() && !verb.verb_id.is_empty() {
                    entry.0 = verb.verb_id;
                }
                entry.1.insert(verb.item_type);
            }

            for (clsid, (verb_id, item_types)) in grouped {
                let id = format!("win11_modern:{}", clsid.to_ascii_lowercase());
                if !seen_ids.insert(id.clone()) {
                    continue;
                }

                let item_type_summary = format_item_types(&item_types);
                let class_path = format!(r"PackagedCom\Package\{pkg}\Class\{clsid}");
                let dll_rel = self
                    .reg
                    .value_string(RegistryHive::Hkcr, &class_path, "DllPath");
                let target_path = dll_rel.as_deref().map(|rel| {
                    let expanded = self.env.expand_env_vars(rel.trim());
                    if is_absolute_win_path(&expanded) {
                        expanded
                    } else {
                        let primary = format!(
                            r"{}\{}",
                            dll_base_folder.trim_end_matches('\\'),
                            expanded.trim_start_matches('\\')
                        );
                        if self.env.path_exists(&primary) {
                            primary
                        } else {
                            let alt = format!(
                                r"{}\{}",
                                windows_apps_root.trim_end_matches('\\'),
                                expanded.trim_start_matches('\\')
                            );
                            if self.env.path_exists(&alt) {
                                alt
                            } else {
                                primary
                            }
                        }
                    }
                });

                let target_exists = target_path.as_deref().map(|p| self.env.path_exists(p));
                let is_dead_entry = matches!(target_exists, Some(false));
                let is_blocked = blocked_clsids.contains(&clsid);

                let status = if is_blocked {
                    ItemStatus::DisabledByBlockedClsid
                } else if is_dead_entry {
                    ItemStatus::InvalidTarget
                } else {
                    ItemStatus::Enabled
                };

                let (protection, protection_reason) = classify_protection(
                    MenuKind::Win11ModernCom,
                    &verb_id,
                    Some(&clsid),
                    target_path.as_deref(),
                    Some(&pkg),
                );

                let display_name =
                    if verb_id.is_empty() || verb_id.eq_ignore_ascii_case(&pkg_display_name) {
                        pkg_display_name.clone()
                    } else {
                        format!("{pkg_display_name} ({verb_id})")
                    };

                entries.push(MenuEntry {
                    id,
                    display_name,
                    raw_name: if verb_id.is_empty() {
                        clsid.clone()
                    } else {
                        verb_id
                    },
                    source_app: pkg_display_name.clone(),
                    scope: MenuScope::Win11Modern,
                    kind: MenuKind::Win11ModernCom,
                    status,
                    protection,
                    protection_reason,
                    registry_hive: Some(RegistryHive::Hkcr),
                    registry_path: format!(r"HKCR\{class_path}"),
                    command: None,
                    icon_location: pkg_logo_path.clone(),
                    clsid: Some(clsid),
                    package_full_name: Some(pkg.clone()),
                    item_type_filter: Some(item_type_summary),
                    extended_shift_only: false,
                    position: None,
                    target_path,
                    reference_class: None,
                    target_exists,
                    is_dead_entry,
                });
            }
        }
    }

    fn scan_shell_new(&self, entries: &mut Vec<MenuEntry>, seen_ids: &mut BTreeSet<String>) {
        for key in self.reg.subkeys(RegistryHive::Hkcr, "") {
            if !key.starts_with('.') {
                continue;
            }
            let prog_id = self
                .reg
                .value_string(RegistryHive::Hkcr, &key, "")
                .filter(|s| !s.trim().is_empty());

            // Windows checks both `.<ext>\ShellNew` and `.<ext>\<ProgID>\ShellNew`.
            // Also detect lossless disabled backup keys (`ShellNew.frcm_disabled`) so
            // users can toggle them back on anytime.
            let mut active_candidates = vec![format!(r"{key}\ShellNew")];
            let mut disabled_candidates = vec![format!(r"{key}\ShellNew.frcm_disabled")];
            if let Some(ref pid) = prog_id {
                active_candidates.push(format!(r"{key}\{pid}\ShellNew"));
                disabled_candidates.push(format!(r"{key}\{pid}\ShellNew.frcm_disabled"));
            }

            let is_valid_shell_new = |path: &String| -> bool {
                self.reg.key_exists(RegistryHive::Hkcr, path)
                    && ["NullFile", "FileName", "Data", "Command"]
                        .iter()
                        .any(|v| self.reg.value_exists(RegistryHive::Hkcr, path, v))
            };

            let (shell_new_path, status) =
                if let Some(p) = active_candidates.into_iter().find(&is_valid_shell_new) {
                    (p, ItemStatus::Enabled)
                } else if let Some(p) = disabled_candidates.into_iter().find(&is_valid_shell_new) {
                    (p, ItemStatus::DisabledHidden)
                } else {
                    continue;
                };

            let id = format!("shell_new:{}", key.to_ascii_lowercase());
            if !seen_ids.insert(id.clone()) {
                continue;
            }

            let item_name = self
                .reg
                .value_string(RegistryHive::Hkcr, &shell_new_path, "ItemName");
            let prog_desc = prog_id
                .as_deref()
                .and_then(|pid| self.reg.value_string(RegistryHive::Hkcr, pid, ""));

            let resolved_label =
                self.resolve_display_name(item_name.as_deref().or(prog_desc.as_deref()), &key);
            let display_name = if resolved_label.eq_ignore_ascii_case(&key) {
                format!("新建 {key}")
            } else {
                format!("{resolved_label} ({key})")
            };

            let protection = if key.eq_ignore_ascii_case(".txt") || key.eq_ignore_ascii_case(".lnk")
            {
                ProtectionLevel::SystemOptional
            } else {
                ProtectionLevel::ThirdParty
            };

            entries.push(MenuEntry {
                id,
                display_name,
                raw_name: key.clone(),
                source_app: prog_id.unwrap_or_else(|| "ShellNew".to_string()),
                scope: MenuScope::ShellNew,
                kind: MenuKind::ShellNew,
                status,
                protection,
                protection_reason: if protection == ProtectionLevel::SystemOptional {
                    Some(crate::protection::SHELL_NEW_REASON.to_string())
                } else {
                    None
                },
                registry_hive: Some(RegistryHive::Hkcr),
                registry_path: format!(r"HKCR\{shell_new_path}"),
                command: self
                    .reg
                    .value_string(RegistryHive::Hkcr, &shell_new_path, "Command")
                    .or_else(|| {
                        self.reg
                            .value_string(RegistryHive::Hkcr, &shell_new_path, "FileName")
                    }),
                icon_location: self.reg.value_string(
                    RegistryHive::Hkcr,
                    &shell_new_path,
                    "IconPath",
                ),
                clsid: None,
                package_full_name: None,
                item_type_filter: Some(key),
                extended_shift_only: false,
                position: None,
                target_path: None,
                reference_class: None,
                target_exists: None,
                is_dead_entry: false,
            });
        }
    }

    fn scan_send_to(&self, entries: &mut Vec<MenuEntry>, seen_ids: &mut BTreeSet<String>) {
        for item in self.env.list_sendto_entries() {
            if item.file_name.eq_ignore_ascii_case("desktop.ini") {
                continue;
            }
            let id = format!("send_to:{}", item.file_name.to_ascii_lowercase());
            if !seen_ids.insert(id.clone()) {
                continue;
            }
            let display = item
                .file_name
                .strip_suffix(".lnk")
                .or_else(|| item.file_name.strip_suffix(".LNK"))
                .unwrap_or(&item.file_name)
                .to_string();

            entries.push(MenuEntry {
                id,
                display_name: display,
                raw_name: item.file_name,
                source_app: "SendTo".to_string(),
                scope: MenuScope::SendTo,
                kind: MenuKind::SendTo,
                status: if item.is_hidden {
                    ItemStatus::DisabledHidden
                } else {
                    ItemStatus::Enabled
                },
                protection: ProtectionLevel::ThirdParty,
                protection_reason: None,
                registry_hive: None,
                registry_path: item.full_path.clone(),
                command: None,
                icon_location: None,
                clsid: None,
                package_full_name: None,
                item_type_filter: None,
                extended_shift_only: false,
                position: None,
                target_path: Some(item.full_path),
                reference_class: None,
                target_exists: Some(true),
                is_dead_entry: false,
            });
        }
    }

    fn resolve_clsid_binary(&self, clsid: &str) -> Option<String> {
        let inproc = format!(r"CLSID\{clsid}\InprocServer32");
        let local = format!(r"CLSID\{clsid}\LocalServer32");
        let raw = self
            .reg
            .value_string(RegistryHive::Hkcr, &inproc, "")
            .or_else(|| self.reg.value_string(RegistryHive::Hkcr, &local, ""))?;
        self.resolve_command_target(&raw)
    }

    fn resolve_command_target(&self, raw_cmd: &str) -> Option<String> {
        let extracted = extract_executable_path(raw_cmd)?;
        let expanded = self.env.expand_env_vars(&extracted);
        let cleaned = expanded.trim().trim_matches('"').to_string();
        if is_absolute_win_path(&cleaned) {
            Some(cleaned)
        } else {
            None
        }
    }

    fn resolve_appx_logo_file(
        &self,
        rel_logo: &str,
        primary_root: &str,
        windows_apps_root: &str,
    ) -> Option<String> {
        let rel_clean = rel_logo.trim().replace('/', "\\");
        let rel_clean = rel_clean.trim_start_matches('\\');
        if rel_clean.is_empty() {
            return None;
        }
        let (stem, ext) = match rel_clean.rfind('.') {
            Some(dot) => (&rel_clean[..dot], &rel_clean[dot..]),
            None => (rel_clean, ".png"),
        };
        // Prefer crisp 48/32 targetsize or 200/100 scale variants common in MSIX packages
        let variants = [
            rel_clean.to_string(),
            format!("{stem}.targetsize-48_altform-unplated{ext}"),
            format!("{stem}.targetsize-32_altform-unplated{ext}"),
            format!("{stem}.targetsize-48{ext}"),
            format!("{stem}.targetsize-32{ext}"),
            format!("{stem}.scale-200{ext}"),
            format!("{stem}.scale-150{ext}"),
            format!("{stem}.scale-125{ext}"),
            format!("{stem}.scale-100{ext}"),
            format!("{stem}.targetsize-24_altform-unplated{ext}"),
            format!("{stem}.targetsize-24{ext}"),
        ];
        for root in [windows_apps_root, primary_root] {
            let root_trimmed = root.trim_end_matches('\\');
            for variant in &variants {
                let candidate = format!(r"{root_trimmed}\{variant}");
                if self.env.path_exists(&candidate) {
                    return Some(candidate);
                }
            }
        }
        None
    }

    fn resolve_appx_display_name(&self, pkg_full_name: &str, raw_display: &str) -> String {
        let trimmed = raw_display.trim();
        if let Some(res_key) = trimmed.strip_prefix("ms-resource:") {
            let pkg_short = clean_package_name(pkg_full_name);
            let key_clean = res_key.trim_start_matches('/');
            let candidates = [
                format!("@{{{pkg_full_name}?ms-resource://{pkg_short}/Resources/{key_clean}}}"),
                format!("@{{{pkg_full_name}?ms-resource://{pkg_short}/{key_clean}}}"),
                format!("@{{{pkg_full_name}?{trimmed}}}"),
            ];
            for candidate in &candidates {
                if let Some(resolved) = self.env.resolve_indirect_string(candidate) {
                    let cleaned = clean_menu_label(&resolved);
                    if !cleaned.is_empty() && !cleaned.starts_with("ms-resource:") {
                        return cleaned;
                    }
                }
            }
            return pkg_short;
        }
        self.resolve_display_name(Some(trimmed), pkg_full_name)
    }

    fn resolve_display_name(&self, preferred: Option<&str>, fallback: &str) -> String {
        if let Some(raw) = preferred.map(str::trim).filter(|s| !s.is_empty()) {
            if raw.starts_with('@') {
                if let Some(resolved) = self.env.resolve_indirect_string(raw) {
                    let cleaned = clean_menu_label(&resolved);
                    if !cleaned.is_empty() {
                        return cleaned;
                    }
                }
            }
            let cleaned = clean_menu_label(raw);
            if !cleaned.is_empty() {
                return cleaned;
            }
        }
        clean_menu_label(fallback)
    }
}

pub fn extract_executable_path(cmd: &str) -> Option<String> {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(after_quote) = trimmed.strip_prefix('"') {
        if let Some(end_quote) = after_quote.find('"') {
            let candidate = after_quote[..end_quote].trim();
            return (!candidate.is_empty()).then(|| candidate.to_string());
        }
    }

    let lower = trimmed.to_ascii_lowercase();
    for ext in [
        ".exe", ".dll", ".bat", ".cmd", ".com", ".msc", ".vbs", ".ps1",
    ] {
        if let Some(idx) = lower.find(ext) {
            let end = idx + ext.len();
            let boundary_ok = trimmed.len() == end
                || trimmed.as_bytes()[end].is_ascii_whitespace()
                || trimmed.as_bytes()[end] == b','
                || trimmed.as_bytes()[end] == b'"';
            if boundary_ok {
                let candidate = trimmed[..end].trim().trim_matches('"');
                if !candidate.is_empty() {
                    return Some(candidate.to_string());
                }
            }
        }
    }

    let first = trimmed.split_whitespace().next()?;
    (!first.is_empty()).then(|| first.to_string())
}

pub fn is_absolute_win_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    (bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/'))
        || path.starts_with(r"\\")
}

pub fn clean_menu_label(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '&' {
            if let Some(&'&') = chars.peek() {
                chars.next();
                out.push('&');
            }
        } else {
            out.push(c);
        }
    }
    out.trim().to_string()
}

fn format_item_types(types: &BTreeSet<String>) -> String {
    let list: Vec<&str> = types.iter().map(String::as_str).collect();
    if list.len() <= 3 {
        list.join(", ")
    } else {
        format!("{}, {}, {} 等 {} 种", list[0], list[1], list[2], list.len())
    }
}

fn clean_package_name(pkg_full_name: &str) -> String {
    pkg_full_name
        .split('_')
        .next()
        .unwrap_or(pkg_full_name)
        .to_string()
}

fn infer_source_app(
    target_path: Option<&str>,
    package_name: Option<&str>,
    protection: ProtectionLevel,
    fallback: &str,
) -> String {
    if let Some(pkg) = package_name {
        return clean_package_name(pkg);
    }
    if protection != ProtectionLevel::ThirdParty {
        return WINDOWS_SYSTEM_SOURCE.to_string();
    }
    if let Some(path) = target_path {
        let parts: Vec<&str> = path.split(['\\', '/']).filter(|s| !s.is_empty()).collect();
        if let Some(pos) = parts.iter().position(|p| {
            p.eq_ignore_ascii_case("program files") || p.eq_ignore_ascii_case("program files (x86)")
        }) {
            if let Some(vendor) = parts.get(pos + 1) {
                return (*vendor).to_string();
            }
        }
        if let Some(file_name) = parts.last() {
            return (*file_name).to_string();
        }
    }
    fallback.to_string()
}

fn build_summary(
    entries: &[MenuEntry],
    blocked_clsid_count: usize,
    win11_classic_menu_enabled: bool,
) -> ScanSummary {
    let mut enabled = 0usize;
    let mut disabled = 0usize;
    let mut dead_entries = 0usize;
    let mut system_critical = 0usize;
    let mut system_optional = 0usize;
    let mut third_party = 0usize;
    let mut by_scope: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_kind: BTreeMap<String, usize> = BTreeMap::new();

    for e in entries {
        if e.status.is_enabled() {
            enabled += 1;
        } else {
            disabled += 1;
        }
        if e.is_dead_entry {
            dead_entries += 1;
        }
        match e.protection {
            ProtectionLevel::SystemCritical => system_critical += 1,
            ProtectionLevel::SystemOptional => system_optional += 1,
            ProtectionLevel::ThirdParty => third_party += 1,
        }
        *by_scope.entry(e.scope.as_str().to_string()).or_insert(0) += 1;
        *by_kind.entry(e.kind.as_str().to_string()).or_insert(0) += 1;
    }

    ScanSummary {
        total: entries.len(),
        enabled,
        disabled,
        dead_entries,
        system_critical,
        system_optional,
        third_party,
        blocked_clsid_count,
        win11_classic_menu_enabled,
        by_scope,
        by_kind,
    }
}

pub fn confirmed_missing(path: &str) -> bool {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetDriveTypeW(root: *const u16) -> u32;
        }
        if !is_absolute_win_path(path) || path.starts_with('\\') {
            return false;
        }
        let root: Vec<_> = path[..3].encode_utf16().chain([0]).collect();
        // SAFETY: root is a terminated drive root.
        if unsafe { GetDriveTypeW(root.as_ptr()) } != 3 {
            return false;
        }
    }
    std::fs::metadata(path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::SendToEntryInfo;
    use crate::registry::{MemoryEnv, MemoryRegistry};

    #[test]
    fn scans_classic_shell_com_win11_dead_and_protected_items_without_real_registry() {
        let mut reg = MemoryRegistry::new();
        let mut env = MemoryEnv::new();
        env.env_vars
            .insert("SystemRoot".to_string(), r"C:\Windows".to_string());

        // 1. Classic critical shell verb ("open")
        reg.set_string(
            RegistryHive::Hkcr,
            r"*\shell\open",
            "MUIVerb",
            "@shell32.dll,-8500",
        );
        reg.set_string(
            RegistryHive::Hkcr,
            r"*\shell\open\command",
            "",
            r#"%SystemRoot%\explorer.exe "%1""#,
        );
        env.indirect_strings
            .insert("@shell32.dll,-8500".to_string(), "&打开".to_string());
        env.add_existing_path(r"C:\Windows\explorer.exe");

        // 2. Classic third-party disabled via LegacyDisable
        reg.set_string(
            RegistryHive::Hkcr,
            r"Directory\Background\shell\VSCode",
            "",
            "通过 &Code 打开",
        );
        reg.set_string(
            RegistryHive::Hkcr,
            r"Directory\Background\shell\VSCode",
            "LegacyDisable",
            "",
        );
        reg.set_string(
            RegistryHive::Hkcr,
            r"Directory\Background\shell\VSCode\command",
            "",
            r#""C:\Program Files\VSCode\Code.exe" "%V""#,
        );
        env.add_existing_path(r"C:\Program Files\VSCode\Code.exe");

        // 3. Dead COM shell extension (DLL missing on disk)
        let dead_clsid = "{11111111-2222-3333-4444-555555555555}";
        reg.set_string(
            RegistryHive::Hkcr,
            r"*\shellex\ContextMenuHandlers\GhostSoft",
            "",
            dead_clsid,
        );
        reg.set_string(
            RegistryHive::Hkcr,
            &format!(r"CLSID\{dead_clsid}\InprocServer32"),
            "",
            r"D:\Removed\GhostSoft\ghost.dll",
        );

        // 4. Win11 modern menu item blocked in HKCU\Shell Extensions\Blocked
        let modern_clsid = "{0002DEAD-9BF7-4CFA-8A5C-DE8679340001}";
        let pkg = "BandiViewShellext_1.0.0.2_x64__y8jx0atjth7em";
        reg.set_named_string(
            RegistryHive::Hkcu,
            BLOCKED_EXTENSIONS_PATH,
            modern_clsid,
            "",
        );
        reg.set_string(
            RegistryHive::Hkcr,
            &format!(r"PackagedCom\Package\{pkg}\Class\{modern_clsid}"),
            "DllPath",
            "bvshell.x64.dll",
        );
        let repo = format!(
            r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages\{pkg}"
        );
        reg.set_string(RegistryHive::Hkcu, &repo, "DisplayName", "ShellBandiView");
        reg.set_string(
            RegistryHive::Hkcu,
            &repo,
            "PackageRootFolder",
            r"C:\Program Files\BandiView\shell",
        );
        env.add_existing_path(r"C:\Program Files\BandiView\shell\bvshell.x64.dll");
        env.add_text_file(
            r"C:\Program Files\BandiView\shell\AppxManifest.xml",
            r#"
            <Package>
              <desktop4:FileExplorerContextMenus>
                <desktop5:ItemType Type=".png">
                  <desktop5:Verb Id="Preview" Clsid="0002DEAD-9BF7-4CFA-8A5C-DE8679340001" />
                </desktop5:ItemType>
                <desktop5:ItemType Type=".jpg">
                  <desktop5:Verb Id="Preview" Clsid="0002DEAD-9BF7-4CFA-8A5C-DE8679340001" />
                </desktop5:ItemType>
              </desktop4:FileExplorerContextMenus>
            </Package>
            "#,
        );

        // 5. ShellNew (nested <ProgID>\ShellNew) + SendTo + Win11 Classic style enabled
        reg.set_string(RegistryHive::Hkcr, ".txt", "", "txtfile");
        reg.set_string(RegistryHive::Hkcr, "txtfile", "", "文本文档");
        reg.set_string(RegistryHive::Hkcr, r".txt\txtfile\ShellNew", "NullFile", "");
        env.sendto_entries.push(SendToEntryInfo {
            file_name: "桌面快捷方式.lnk".to_string(),
            full_path: r"C:\Users\Test\AppData\Roaming\Microsoft\Windows\SendTo\桌面快捷方式.lnk"
                .to_string(),
            is_hidden: false,
        });
        reg.set_string(RegistryHive::Hkcu, WIN11_CLASSIC_OVERRIDE_PATH, "", "");

        let scanner = ContextMenuScanner::new(&reg, &env);
        let report = scanner.scan_all();

        assert!(report.summary.win11_classic_menu_enabled);
        assert_eq!(report.summary.blocked_clsid_count, 1);
        assert_eq!(report.summary.total, 6);
        assert_eq!(report.summary.dead_entries, 1);
        assert_eq!(report.summary.system_critical, 1);

        let open_item = report
            .entries
            .iter()
            .find(|e| e.raw_name == "open")
            .expect("open verb scanned");
        assert_eq!(open_item.display_name, "打开");
        assert_eq!(open_item.source_app, "Windows 系统");
        assert_eq!(open_item.protection, ProtectionLevel::SystemCritical);
        assert_eq!(open_item.status, ItemStatus::Enabled);

        let vscode_item = report
            .entries
            .iter()
            .find(|e| e.raw_name == "VSCode")
            .expect("vscode verb scanned");
        assert_eq!(vscode_item.display_name, "通过 Code 打开");
        assert_eq!(vscode_item.status, ItemStatus::DisabledByLegacyFlag);
        assert_eq!(vscode_item.source_app, "VSCode");

        let dead_item = report
            .entries
            .iter()
            .find(|e| e.raw_name == "GhostSoft")
            .expect("ghost com scanned");
        assert!(dead_item.is_dead_entry);
        assert_eq!(dead_item.status, ItemStatus::InvalidTarget);

        let modern_item = report
            .entries
            .iter()
            .find(|e| e.scope == MenuScope::Win11Modern)
            .expect("win11 modern scanned");
        assert_eq!(modern_item.status, ItemStatus::DisabledByBlockedClsid);
        assert_eq!(modern_item.display_name, "ShellBandiView (Preview)");
        assert_eq!(modern_item.item_type_filter.as_deref(), Some(".jpg, .png"));
        assert_eq!(modern_item.target_exists, Some(true));
    }

    #[test]
    fn extracts_quoted_and_unquoted_executable_paths() {
        assert_eq!(
            extract_executable_path(r#""C:\Program Files\My App\app.exe" "%1""#).as_deref(),
            Some(r"C:\Program Files\My App\app.exe")
        );
        assert_eq!(
            extract_executable_path(r"C:\Tools\tool.exe /open %1").as_deref(),
            Some(r"C:\Tools\tool.exe")
        );
        assert_eq!(
            extract_executable_path(r"C:\Windows\System32\shell32.dll,-50").as_deref(),
            Some(r"C:\Windows\System32\shell32.dll")
        );
    }

    #[test]
    fn resolves_sparse_package_manifest_from_windows_apps_and_dll_from_external_folder() {
        let mut reg = MemoryRegistry::new();
        let mut env = MemoryEnv::new();
        env.env_vars
            .insert("ProgramFiles".to_string(), r"C:\Program Files".to_string());

        let clsid = "{AAAA1111-2222-3333-4444-555566667777}";
        let pkg = "DemoSparse_1.0.0.0_x64__abc";
        reg.set_string(
            RegistryHive::Hkcr,
            &format!(r"PackagedCom\Package\{pkg}\Class\{clsid}"),
            "DllPath",
            "shell.dll",
        );
        let repo = format!(
            r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages\{pkg}"
        );
        reg.set_string(RegistryHive::Hkcu, &repo, "DisplayName", "DemoSparse");
        reg.set_string(
            RegistryHive::Hkcu,
            &repo,
            "PackageRootFolder",
            r"C:\Tools\DemoSparse",
        );
        env.add_existing_path(r"C:\Tools\DemoSparse\shell.dll");
        env.add_text_file(
            &format!(r"C:\Program Files\WindowsApps\{pkg}\AppxManifest.xml"),
            &format!(
                r#"<Package><desktop4:FileExplorerContextMenus><desktop5:ItemType Type="*"><desktop5:Verb Id="Scan" Clsid="{clsid}"/></desktop5:ItemType></desktop4:FileExplorerContextMenus></Package>"#
            ),
        );

        let report = ContextMenuScanner::new(&reg, &env).scan_all();
        assert_eq!(report.entries.len(), 1);
        assert_eq!(report.entries[0].display_name, "DemoSparse (Scan)");
        assert_eq!(
            report.entries[0].target_path.as_deref(),
            Some(r"C:\Tools\DemoSparse\shell.dll")
        );
        assert_eq!(report.entries[0].target_exists, Some(true));
    }
}
