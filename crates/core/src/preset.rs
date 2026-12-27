use crate::model::{
    CustomMenuPosition, CustomMenuSpec, MenuEntry, MenuKind, MenuScope, ProtectionLevel, ScanReport,
};
use crate::protection::normalize_clsid;
use crate::templates::{
    builtin_templates, find_template, installed_template_ids, template_id_from_key_name,
    template_install_state, TemplateInstallState,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::time::{SystemTime, UNIX_EPOCH};

pub const PRESET_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PresetDisableRule {
    pub id: String,
    pub kind: MenuKind,
    pub scope: MenuScope,
    pub display_name: String,
    pub source_app: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clsid: Option<String>,
    pub raw_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PresetBundle {
    pub schema_version: u32,
    pub app_version: String,
    pub exported_at_unix: u64,
    #[serde(default)]
    pub win11_classic_menu: Option<bool>,
    #[serde(default)]
    pub disabled_rules: Vec<PresetDisableRule>,
    #[serde(default)]
    pub installed_templates: Vec<String>,
    #[serde(default)]
    pub custom_menus: Vec<CustomMenuSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PresetPlanItem {
    pub label: String,
    pub detail: String,
    #[serde(default)]
    pub entry_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PresetImportPlan {
    pub schema_version: u32,
    pub win11_style_change: Option<bool>,
    pub to_disable: Vec<PresetPlanItem>,
    pub to_install_templates: Vec<String>,
    pub to_create_custom: Vec<CustomMenuSpec>,
    pub already_satisfied: Vec<PresetPlanItem>,
    pub skipped_missing: Vec<PresetPlanItem>,
    pub blocked_critical: Vec<PresetPlanItem>,
}

impl PresetImportPlan {
    pub fn total_changes(&self) -> usize {
        self.to_disable.len()
            + self.to_install_templates.len()
            + self.to_create_custom.len()
            + usize::from(self.win11_style_change.is_some())
    }
}

/// Exports the current system context menu customization state into a portable, privacy-clean
/// JSON preset bundle (excluding local machine paths and SystemCritical items).
pub fn export_preset(report: &ScanReport, app_version: &str) -> PresetBundle {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let mut seen_disabled = BTreeSet::new();
    let mut disabled_rules = Vec::new();
    for e in &report.entries {
        if e.status.is_enabled()
            || e.protection == ProtectionLevel::SystemCritical
            || e.shared_block_read_only()
        {
            continue;
        }
        if !seen_disabled.insert(e.id.clone()) {
            continue;
        }
        disabled_rules.push(PresetDisableRule {
            id: e.id.clone(),
            kind: e.kind,
            scope: e.scope,
            display_name: e.display_name.clone(),
            source_app: e.source_app.clone(),
            clsid: e.clsid.clone(),
            raw_name: e.raw_name.clone(),
        });
    }

    let installed_templates = installed_template_ids(report);

    // Export user-created custom classic shell menus (`frcm_custom_*` keys under user scope)
    let mut custom_menus = Vec::new();
    for e in &report.entries {
        if e.kind != MenuKind::ClassicShell
            || e.protection == ProtectionLevel::SystemCritical
            || !e.status.is_enabled()
        {
            continue;
        }
        if template_id_from_key_name(&e.raw_name).is_some() {
            continue;
        }
        if !e.raw_name.to_ascii_lowercase().starts_with("frcm_custom_") {
            continue;
        }
        let Some(cmd) = e.command.as_deref().filter(|s| !s.trim().is_empty()) else {
            continue;
        };
        let position = match e.position.as_deref().map(|s| s.to_ascii_lowercase()) {
            Some(ref s) if s == "top" => CustomMenuPosition::Top,
            Some(ref s) if s == "bottom" => CustomMenuPosition::Bottom,
            _ => CustomMenuPosition::Default,
        };
        custom_menus.push(CustomMenuSpec {
            scope: e.scope,
            display_name: e.display_name.clone(),
            command: cmd.to_string(),
            icon_location: e.icon_location.clone(),
            extended_shift_only: e.extended_shift_only,
            position,
        });
    }

    PresetBundle {
        schema_version: PRESET_SCHEMA_VERSION,
        app_version: app_version.to_string(),
        exported_at_unix: now,
        win11_classic_menu: Some(report.summary.win11_classic_menu_enabled),
        disabled_rules,
        installed_templates,
        custom_menus,
    }
}

/// Computes a side-effect-free diff preview comparing a preset bundle against the live scan report.
pub fn preview_preset_import(bundle: &PresetBundle, report: &ScanReport) -> PresetImportPlan {
    let mut to_disable = Vec::new();
    let mut already_satisfied = Vec::new();
    let mut skipped_missing = Vec::new();
    let mut blocked_critical = Vec::new();

    let win11_style_change = bundle
        .win11_classic_menu
        .filter(|&target| target != report.summary.win11_classic_menu_enabled);
    if let Some(target) = bundle.win11_classic_menu {
        if target == report.summary.win11_classic_menu_enabled {
            already_satisfied.push(PresetPlanItem {
                label: "Win11 菜单风格".to_string(),
                detail: if target {
                    "已处于经典右键风格".to_string()
                } else {
                    "已处于新版现代风格".to_string()
                },
                entry_id: None,
            });
        }
    }

    let mut seen_target_ids = BTreeSet::new();
    for rule in &bundle.disabled_rules {
        match find_matching_entry(rule, &report.entries) {
            Some(entry) => {
                if !seen_target_ids.insert(entry.id.clone()) {
                    continue;
                }
                if entry.protection == ProtectionLevel::SystemCritical {
                    blocked_critical.push(PresetPlanItem {
                        label: entry.display_name.clone(),
                        detail: entry
                            .protection_reason
                            .clone()
                            .unwrap_or_else(|| "系统核心保护项禁止禁用".to_string()),
                        entry_id: Some(entry.id.clone()),
                    });
                } else if !entry.status.is_enabled() {
                    already_satisfied.push(PresetPlanItem {
                        label: entry.display_name.clone(),
                        detail: format!("已处于禁用状态 ({})", entry.scope.label_zh()),
                        entry_id: Some(entry.id.clone()),
                    });
                } else {
                    to_disable.push(PresetPlanItem {
                        label: entry.display_name.clone(),
                        detail: format!("{} · {}", entry.source_app, entry.scope.label_zh()),
                        entry_id: Some(entry.id.clone()),
                    });
                }
            }
            None => {
                skipped_missing.push(PresetPlanItem {
                    label: rule.display_name.clone(),
                    detail: format!(
                        "本机未找到对应项 ({} · {})",
                        rule.source_app,
                        rule.scope.label_zh()
                    ),
                    entry_id: Some(rule.id.clone()),
                });
            }
        }
    }

    let mut to_install_templates = Vec::new();
    let mut seen_tpl = BTreeSet::new();
    for tpl_id in &bundle.installed_templates {
        let norm = tpl_id.trim().to_ascii_lowercase();
        if !seen_tpl.insert(norm.clone()) {
            continue;
        }
        match find_template(&norm) {
            Some(tpl) => match template_install_state(&tpl, report) {
                TemplateInstallState::Installed => {
                    already_satisfied.push(PresetPlanItem {
                        label: tpl.name_zh.clone(),
                        detail: "实用模板已安装".to_string(),
                        entry_id: None,
                    });
                }
                TemplateInstallState::NotInstalled | TemplateInstallState::Partial => {
                    to_install_templates.push(tpl.id);
                }
            },
            None => {
                skipped_missing.push(PresetPlanItem {
                    label: format!("模板: {tpl_id}"),
                    detail: "当前版本不含此内置模板 ID，已跳过".to_string(),
                    entry_id: None,
                });
            }
        }
    }

    let mut to_create_custom = Vec::new();
    for spec in &bundle.custom_menus {
        let name = spec.display_name.trim();
        let cmd = spec.command.trim();
        if name.is_empty() || cmd.is_empty() {
            continue;
        }
        if to_create_custom.contains(spec) {
            continue;
        }
        let exists = report.entries.iter().any(|e| {
            e.kind == MenuKind::ClassicShell
                && e.scope == spec.scope
                && e.display_name.eq_ignore_ascii_case(name)
                && e.extended_shift_only == spec.extended_shift_only
                && e.icon_location == spec.icon_location
                && CustomMenuPosition::from_reg_value(e.position.as_deref()) == spec.position
                && e.command.as_deref().is_some_and(|c| c.trim() == cmd)
        });
        if exists {
            already_satisfied.push(PresetPlanItem {
                label: name.to_string(),
                detail: format!("自定义菜单已存在 ({})", spec.scope.label_zh()),
                entry_id: None,
            });
        } else {
            to_create_custom.push(spec.clone());
        }
    }

    // Keep ordering deterministic according to builtin catalog for template installations
    let catalog_order: Vec<String> = builtin_templates().into_iter().map(|t| t.id).collect();
    to_install_templates.sort_by_key(|id| {
        catalog_order
            .iter()
            .position(|c| c == id)
            .unwrap_or(usize::MAX)
    });

    PresetImportPlan {
        schema_version: bundle.schema_version,
        win11_style_change,
        to_disable,
        to_install_templates,
        to_create_custom,
        already_satisfied,
        skipped_missing,
        blocked_critical,
    }
}

fn find_matching_entry<'a>(
    rule: &PresetDisableRule,
    entries: &'a [MenuEntry],
) -> Option<&'a MenuEntry> {
    // 1. Exact stable ID match
    if let Some(found) = entries
        .iter()
        .find(|e| e.id == rule.id && e.scope == rule.scope && e.kind == rule.kind)
    {
        return Some(found);
    }
    // A verb such as "edit" can be registered independently for many types.
    // Never let an older wildcard preset target a type-specific registration.
    let association = |id: &str| id.starts_with("classic_shell:file:assoc:");
    if association(&rule.id) {
        return None;
    }
    // 2. Normalized CLSID + scope match (portable across machines with different key casing)
    if let Some(target_clsid) = rule.clsid.as_deref().and_then(normalize_clsid) {
        if let Some(found) = entries.iter().find(|e| {
            !association(&e.id)
                && e.scope == rule.scope
                && e.kind == rule.kind
                && e.clsid
                    .as_deref()
                    .and_then(normalize_clsid)
                    .is_some_and(|c| c == target_clsid)
        }) {
            return Some(found);
        }
    }
    // 3. Kind + scope + raw_name fallback (covers SendTo & ShellNew & classic shell)
    entries.iter().find(|e| {
        !association(&e.id)
            && e.kind == rule.kind
            && e.scope == rule.scope
            && e.raw_name.eq_ignore_ascii_case(&rule.raw_name)
    })
}

impl PresetBundle {
    pub fn validate(&self) -> Result<(), String> {
        let valid = |s: &str| s.len() <= 8192 && !s.chars().any(char::is_control);
        if self.schema_version != PRESET_SCHEMA_VERSION
            || self.disabled_rules.len() > 2048
            || self.custom_menus.len() > 256
            || self.installed_templates.len() > 64
            || self.custom_menus.iter().any(|m| {
                !matches!(
                    m.scope,
                    MenuScope::AllFiles
                        | MenuScope::Directory
                        | MenuScope::DirectoryBackground
                        | MenuScope::DesktopBackground
                ) || m.display_name.trim().is_empty()
                    || m.command.trim().is_empty()
                    || !valid(&m.display_name)
                    || !valid(&m.command)
                    || m.icon_location.as_deref().is_some_and(|i| !valid(i))
            })
            || self.disabled_rules.iter().any(|r| {
                ![&r.id, &r.display_name, &r.raw_name, &r.source_app]
                    .iter()
                    .all(|v| valid(v))
            })
            || self.installed_templates.iter().any(|t| !valid(t))
        {
            return Err("无效或过大的预设 / Invalid or oversized preset".into());
        }
        Ok(())
    }
}

#[test]
fn reject_invalid_presets_before_preview() {
    let mut bundle = export_preset(&ScanReport::default(), "test");
    assert!(bundle.validate().is_ok());
    bundle.installed_templates = vec!["unknown".into(); 65];
    assert!(bundle.validate().is_err());
    bundle.installed_templates = vec!["invalid\0name".into()];
    assert!(bundle.validate().is_err());
    bundle.installed_templates.clear();
    bundle.schema_version += 1;
    assert!(bundle.validate().is_err());
}
