use crate::localized_names::known_localized_title;
use crate::model::{CustomMenuPosition, CustomMenuSpec, MenuScope, ProtectionLevel};
use crate::mutation::MutationEngine;
use crate::registry::{RegistryStore, SystemEnvView};
use crate::scanner::ContextMenuScanner;
use crate::sendto::SendToStore;
use crate::snapshot::SnapshotStore;
use serde_json::{json, Value};
use std::path::Path;

pub const MCP_PROTOCOL_VERSION: &str = "2025-03-26";
pub const MCP_SERVER_NAME: &str = "fuck-right-click-menu";
pub const MCP_SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Result of handling a single MCP JSON-RPC 2.0 request.
#[derive(Debug, Clone)]
pub struct McpDispatchOutput {
    /// JSON-RPC response payload (`None` for notifications such as `notifications/initialized`).
    pub response: Option<Value>,
    /// Human-readable mutation summary when a tool modified the registry or SendTo folder,
    /// allowing the GUI to auto-refresh and display a toast notification.
    pub mutated_action: Option<String>,
    /// Whether the mutation benefits from restarting `explorer.exe`.
    pub requires_explorer_restart: bool,
}

/// Processes a single MCP JSON-RPC 2.0 request against the provided backend stores.
/// All mutating tools strictly pass through `MutationEngine` (snapshot-before-write + critical item guard).
pub fn handle_mcp_request<R, E, S, T>(
    raw: &Value,
    reg: &mut R,
    env: &E,
    snapshots: &mut S,
    sendto: &mut T,
) -> McpDispatchOutput
where
    R: RegistryStore,
    E: SystemEnvView,
    S: SnapshotStore,
    T: SendToStore,
{
    handle_mcp_request_with_scripts_dir(raw, reg, env, snapshots, sendto, None)
}

/// Processes a single MCP JSON-RPC 2.0 request with an optional portable `scripts_dir`
/// for writing and rolling back injection-safe PowerShell `-File` template scripts.
pub fn handle_mcp_request_with_scripts_dir<R, E, S, T>(
    raw: &Value,
    reg: &mut R,
    env: &E,
    snapshots: &mut S,
    sendto: &mut T,
    scripts_dir: Option<&Path>,
) -> McpDispatchOutput
where
    R: RegistryStore,
    E: SystemEnvView,
    S: SnapshotStore,
    T: SendToStore,
{
    dispatch(
        raw,
        reg,
        env,
        snapshots,
        sendto,
        scripts_dir,
        Access::ReadOnly,
    )
}
mod manage;
mod session;
use crate::mutation::batch::Tickets;
pub use manage::Access;
pub use session::{HttpSession, Proposal};
pub fn dispatch<R: RegistryStore, E: SystemEnvView, S: SnapshotStore, T: SendToStore>(
    raw: &Value,
    reg: &mut R,
    env: &E,
    snapshots: &mut S,
    sendto: &mut T,
    scripts_dir: Option<&Path>,
    access: Access,
) -> McpDispatchOutput {
    static TICKETS: std::sync::LazyLock<[Tickets; 4]> = std::sync::LazyLock::new(Default::default);
    dispatch_in(
        raw,
        reg,
        env,
        snapshots,
        sendto,
        scripts_dir,
        (access, &TICKETS[access as usize]),
    )
}
fn dispatch_in<R: RegistryStore, E: SystemEnvView, S: SnapshotStore, T: SendToStore>(
    raw: &Value,
    reg: &mut R,
    env: &E,
    snapshots: &mut S,
    sendto: &mut T,
    scripts_dir: Option<&Path>,
    (access, tickets): (Access, &Tickets),
) -> McpDispatchOutput {
    let id = raw.get("id").cloned();
    let Some(method) = raw.get("method").and_then(Value::as_str) else {
        return McpDispatchOutput {
            response: Some(jsonrpc_error(
                id,
                -32600,
                "Invalid JSON-RPC request: missing method",
            )),
            mutated_action: None,
            requires_explorer_restart: false,
        };
    };

    // Notifications have no `id` and expect no JSON-RPC response body.
    if id.is_none() || method.starts_with("notifications/") {
        return McpDispatchOutput {
            response: None,
            mutated_action: None,
            requires_explorer_restart: false,
        };
    }

    let params = raw.get("params").cloned().unwrap_or_else(|| json!({}));

    match method {
        "initialize" => {
            let client_ver = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(MCP_PROTOCOL_VERSION);
            let negotiated = if client_ver.starts_with("2024-") || client_ver.starts_with("2025-") {
                client_ver
            } else {
                MCP_PROTOCOL_VERSION
            };
            McpDispatchOutput {
                response: Some(jsonrpc_ok(
                    id,
                    json!({
                        "protocolVersion": negotiated,
                        "capabilities": {
                            "tools": { "listChanged": false }
                        },
                        "serverInfo": {
                            "name": MCP_SERVER_NAME,
                            "version": MCP_SERVER_VERSION
                        },
                        "instructions": "Fuck Right-Click Menu MCP server for safely inspecting, enabling/disabling, creating, editing, and rolling back Windows 10/11 context menu items. Every write automatically creates a rollback snapshot and locks SystemCritical entries."
                    }),
                )),
                mutated_action: None,
                requires_explorer_restart: false,
            }
        }
        "ping" => McpDispatchOutput {
            response: Some(jsonrpc_ok(id, json!({}))),
            mutated_action: None,
            requires_explorer_restart: false,
        },
        "tools/list" => McpDispatchOutput {
            response: Some(jsonrpc_ok(id, json!({ "tools": definitions(access) }))),
            mutated_action: None,
            requires_explorer_restart: false,
        },
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return McpDispatchOutput {
                    response: Some(jsonrpc_error(id, -32602, "Missing tool name")),
                    mutated_action: None,
                    requires_explorer_restart: false,
                };
            };
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let (tool_res, mutated_action, requires_explorer_restart) =
                if manage::permitted(name, &args, access) {
                    execute_tool(
                        name,
                        &args,
                        reg,
                        env,
                        snapshots,
                        sendto,
                        (scripts_dir, tickets),
                    )
                } else {
                    (
                        tool_err("Access denied or explicit confirmation missing"),
                        None,
                        false,
                    )
                };
            McpDispatchOutput {
                response: Some(jsonrpc_ok(id, tool_res)),
                mutated_action,
                requires_explorer_restart,
            }
        }
        other => McpDispatchOutput {
            response: Some(jsonrpc_error(
                id,
                -32601,
                &format!("Method not found: {other}"),
            )),
            mutated_action: None,
            requires_explorer_restart: false,
        },
    }
}

pub fn mcp_tool_definitions() -> Value {
    definitions(Access::ReadOnly)
}
fn definitions(access: Access) -> Value {
    manage::definitions(
        json!([
            {
                "name":"list_guard_rules","description":"List this profile's guard rules, pending review and recent events.",
                "inputSchema":{"type":"object","properties":{}}
            },{
                "name":"set_guard_rule","description":"Protect an already disabled, noncritical classic or modern entry. Auto re-disables exact matches only.",
                "inputSchema":{"type":"object","properties":{"id":{"type":"string"},"policy":{"type":"string","enum":["auto","notify"]}},"required":["id","policy"]}
            },{
                "name":"remove_guard_rule","description":"Stop guarding. Does not enable the menu.",
                "inputSchema":{"type":"object","properties":{"id":{"type":"string"},"pass_action":{"type":"string","enum":["restore","keep_enabled"],"description":"For an active pass only. Restore the block or keep enabled, then remove the rule. Requires confirm."},"confirm":{"type":"boolean"}},"required":["id"]}
            },{
                "name":"check_guard_rules","description":"Check the live scan and apply existing auto rules with snapshots. Never enroll new entries.",
                "inputSchema":{"type":"object","properties":{}}
            },{
                "name":"hide_library_menu","description":"Use the reversible current-user Library Location override on the exact supported system handler.",
                "inputSchema":{"type":"object","properties":{"id":{"type":"string"},"confirm":{"type":"boolean"}},"required":["id","confirm"]}
            },{
                "name":"inspect_menu","description":"Read visible classic Explorer popup labels, the Arke cache or a fixed sample in a non-elevated CLI. A missing caption is not proof of global disablement.",
                "inputSchema":{"type":"object","properties":{"sample":{"type":"string","enum":["explorer","folder","file","image","zip","video","arke_folder","arke_all"]},"label":{"type":"string"}},"required":["sample"]}
            },{
                "name":"forget_arke_label","description":"With Arke closed, back up its menu-rows cache and forget an exact caption across item types. Does not change menu settings.",
                "inputSchema":{"type":"object","properties":{"label":{"type":"string"},"confirm":{"type":"boolean"}},"required":["label","confirm"]}
            },{
                "name": "list_context_menus",
                "description": "Scan and list Windows context menu entries (classic shell, COM handlers, Windows 11 modern extensions, ShellNew, and SendTo). Supports filtering by scope, query keyword, disabled/dead/third-party flags.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "scope": {
                            "type": "string",
                            "description": "Optional scope filter: all, file, directory, directory_bg, folder, drive, desktop_bg, win11_modern, shell_new, send_to"
                        },
                        "query": {
                            "type": "string",
                            "description": "Optional case-insensitive substring matched against display name, source app, raw key, or registry path"
                        },
                        "only_third_party": { "type": "boolean" },
                        "only_disabled": { "type": "boolean" },
                        "only_dead": { "type": "boolean" },
                        "limit": {
                            "type": "integer",
                            "description": "Maximum number of entries to return (default 50, max 200)"
                        }
                    }
                }
            },
            {
                "name": "toggle_context_menu",
                "description": "Losslessly enable or disable a context menu item by its ID (supports classic shell, classic COM, Win11 modern extensions, ShellNew, and SendTo). Automatically saves a rollback snapshot first and blocks SystemCritical items.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "id": { "type": "string", "description": "Entry ID returned by list_context_menus" },
                        "enabled": { "type": "boolean", "description": "true to enable/restore, false to losslessly disable/hide" },
                        "confirm": {"type":"boolean","description":"Confirm impact on shared entries or an active guard rule"}
                    },
                    "required": ["id", "enabled"]
                }
            },
            {
                "name": "create_custom_menu",
                "description": "Create a new user-scoped custom Windows context menu command under HKCU with automatic rollback snapshot.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "display_name": { "type": "string", "description": "Visible menu caption shown on right-click" },
                        "scope": {
                            "type": "string",
                            "enum": ["file", "directory", "directory_bg", "desktop_bg"],
                            "description": "Where the menu appears: file (*), directory, directory_bg, or desktop_bg"
                        },
                        "command": {
                            "type": "string",
                            "description": "Executable command line, e.g. \"C:\\\\Windows\\\\notepad.exe\" \"%1\" (use \"%1\" for file/directory or \"%V\" for directory_bg/desktop_bg)"
                        },
                        "icon_location": { "type": "string", "description": "Optional icon file or binary resource like C:\\\\Windows\\\\notepad.exe,0" },
                        "extended_shift_only": { "type": "boolean", "description": "Only show when holding Shift while right-clicking" },
                        "position": { "type": "string", "enum": ["default", "top", "bottom"] }
                    },
                    "required": ["display_name", "scope", "command"]
                }
            },
            {
                "name": "update_custom_menu",
                "description": "Edit an existing non-critical classic shell context menu entry (name, command, icon, shift-only, position) after automatically saving a full backup snapshot.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "id": { "type": "string", "description": "ClassicShell entry ID returned by list_context_menus" },
                        "display_name": { "type": "string" },
                        "command": { "type": "string" },
                        "icon_location": { "type": "string", "description": "Empty string clears explicit icon" },
                        "extended_shift_only": { "type": "boolean" },
                        "position": { "type": "string", "enum": ["default", "top", "bottom"] }
                    },
                    "required": ["id", "display_name", "command"]
                }
            },
            {
                "name": "add_sendto_shortcut",
                "description": "Add a new program shortcut (.lnk) to the Windows 'Send to' menu with full snapshot rollback support.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "display_name": { "type": "string", "description": "Shortcut name shown in Send To menu" },
                        "target_path": { "type": "string", "description": "Full path to target executable or folder" },
                        "arguments": { "type": "string", "description": "Optional command-line arguments" }
                    },
                    "required": ["display_name", "target_path"]
                }
            },
            {
                "name": "delete_context_menu",
                "description": "Backup (JSON + .reg / file bytes) and delete a non-critical ClassicShell, ClassicCom, or SendTo entry. Requires confirm=true.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "id": { "type": "string" },
                        "confirm": { "type": "boolean", "description": "Must be true to perform deletion" }
                    },
                    "required": ["id", "confirm"]
                }
            },
            {
                "name": "clean_dead_entries",
                "description": "Backup and remove orphaned classic context menu entries whose target executable/DLL no longer exists. Requires confirm=true.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "confirm": { "type": "boolean", "description": "Must be true to execute cleanup" }
                    },
                    "required": ["confirm"]
                }
            },
            {
                "name": "set_win11_menu_style",
                "description": "Switch Windows 11 File Explorer right-click menu between 'classic' and 'modern' style (with automatic rollback snapshot).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "style": { "type": "string", "enum": ["classic", "modern"] }
                    },
                    "required": ["style"]
                }
            },
            {
                "name": "list_snapshots",
                "description": "List recent automatic backup snapshots and operation history (showing before/after diffs and rollback availability).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "limit": { "type": "integer", "description": "Maximum records to return (default 20)" }
                    }
                }
            },
            {
                "name": "rollback_snapshot",
                "description": "Roll back a specific snapshot by ID, or omit snapshot_id to undo the latest undoable change.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "snapshot_id": { "type": "string", "description": "Optional snapshot ID; omit to roll back the latest change" }
                    }
                }
            },
            {
                "name": "list_templates",
                "description": "List all built-in practical Windows context menu templates (Copy Full Path, Open Terminal, SHA-256 Hash, etc.) and their current install state.",
                "inputSchema": {
                    "type": "object",
                    "properties": {}
                }
            },
            {
                "name": "apply_template",
                "description": "Install or uninstall a built-in practical template atomically with an automatic rollback snapshot.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "template_id": { "type": "string", "description": "Template ID from list_templates (e.g. 'copy_full_path', 'compute_sha256')" },
                        "install": { "type": "boolean", "description": "true to install, false to uninstall" },
                        "lang": { "type": "string", "enum": ["zh", "en"], "description": "Menu caption language when installing (default 'zh')" }
                    },
                    "required": ["template_id", "install"]
                }
            },
            {
                "name": "export_preset",
                "description": "Export the current machine's disabled context menu rules, Win11 menu style, installed templates, and custom menus as a portable JSON preset bundle.",
                "inputSchema": {
                    "type": "object",
                    "properties": {}
                }
            },
            {
                "name": "preview_preset",
                "description": "Preview what changes a JSON preset bundle would apply to this machine without writing anything (shows disables, template installs, custom creations, missing skips, and protected blocks).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "preset": { "type": "object", "description": "PresetBundle JSON object previously produced by export_preset" }
                    },
                    "required": ["preset"]
                }
            }
        ]),
        access,
    )
}

fn execute_tool<R, E, S, T>(
    name: &str,
    args: &Value,
    reg: &mut R,
    env: &E,
    snapshots: &mut S,
    sendto: &mut T,
    (scripts_dir, tickets): (Option<&Path>, &Tickets),
) -> (Value, Option<String>, bool)
where
    R: RegistryStore,
    E: SystemEnvView,
    S: SnapshotStore,
    T: SendToStore,
{
    if !valid_arguments(name, args) {
        return (tool_err("Invalid tool parameters"), None, false);
    }
    match name {
        "list_menu_apps"
        | "get_app_menus"
        | "get_menu_changes"
        | "preview_batch_operation"
        | "apply_batch_operation"
        | "diagnose_menu"
        | "get_guard_health"
        | "get_guard_events"
        | "resolve_menu_labels"
        | "explain_menu_visibility"
        | "get_cleanup_suggestions"
        | "get_app_guard_stats"
        | "find_guard_replacements"
        | "preview_guard_migration"
        | "get_upgrade_readiness"
        | "apply_guard_migration"
        | "get_menu_dependencies" => match manage::run(name, args, reg, env, snapshots, tickets) {
            Ok((p, restart)) => (
                tool_ok_json(&p),
                matches!(name, "apply_batch_operation" | "apply_guard_migration")
                    .then(|| name.into()),
                restart,
            ),
            Err(e) => (tool_err(&e), None, false),
        },
        "list_guard_rules" | "set_guard_rule" | "remove_guard_rule" | "check_guard_rules"
        | "hide_library_menu" | "inspect_menu" | "forget_arke_label" => {
            let id = args["id"].as_str().unwrap_or_default();
            let label = args["label"].as_str().unwrap_or_default().trim();
            let run = || -> Result<(Value, bool, bool), String> {
                use crate::guard;
                let err = |e: crate::MutationError| e.to_string();
                match name {
                    "list_guard_rules" => {
                        let b = snapshots.guard_book().map_err(err)?;
                        Ok((
                            json!({"rules":b.rules,"events":b.events,"watching":b.watching.keys().collect::<Vec<_>>()}),
                            false,
                            false,
                        ))
                    }
                    "remove_guard_rule" => {
                        if let Some(action) = args["pass_action"].as_str() {
                            if args["confirm"] != true {
                                return Err("Confirmation required".into());
                            }
                            let report = ContextMenuScanner::new(reg, env).scan_all();
                            let restart = guard::remove_pass(
                                reg,
                                snapshots,
                                &report,
                                id,
                                action == "restore",
                            )
                            .map_err(err)?;
                            return Ok((json!({"removed":true}), true, restart));
                        }
                        let removed = guard::remove(snapshots, id).map_err(err)?;
                        Ok((json!({"removed":removed}), removed, false))
                    }
                    "inspect_menu" => {
                        let sample = args["sample"].as_str().unwrap_or_default();
                        let labels = env.menu_labels(sample)?;
                        let found = (!label.is_empty())
                            .then(|| labels.iter().any(|s| s.eq_ignore_ascii_case(label)));
                        Ok((
                            json!({"sample":sample,"cache_only":sample.starts_with("arke_"),"labels":labels,"label_present":found}),
                            false,
                            false,
                        ))
                    }
                    "forget_arke_label" => {
                        if label.is_empty()
                            || label.chars().count() > 200
                            || args["confirm"] != true
                        {
                            return Err("Confirm exact label".into());
                        }
                        Ok((json!({"backup":env.forget_arke_label(label)?}), true, false))
                    }
                    _ => {
                        let report = ContextMenuScanner::new(reg, env).scan_all();
                        match name {
                            "set_guard_rule" => {
                                let policy = serde_json::from_value(args["policy"].clone())
                                    .map_err(|e| e.to_string())?;
                                guard::set(reg, snapshots, &report, id, policy).map_err(err)?;
                                Ok((json!({"id":id,"policy":policy}), true, false))
                            }
                            "check_guard_rules" => {
                                let check = guard::check(reg, snapshots, &report, guard::now())
                                    .map_err(err)?;
                                Ok((json!(check), true, check.disabled > 0))
                            }
                            _ => {
                                if args["confirm"] != true {
                                    return Err("Confirmation required".into());
                                }
                                let e = report
                                    .entries
                                    .iter()
                                    .find(|e| e.id == id)
                                    .ok_or("Entry missing")?;
                                let out = MutationEngine::new(reg, snapshots)
                                    .hide_library(e)
                                    .map_err(err)?;
                                Ok((json!({"snapshot_id":out.snapshot_id}), true, true))
                            }
                        }
                    }
                }
            };
            let mut run = run;
            match run() {
                Ok((data, changed, restart)) => (
                    tool_ok_json(&data),
                    changed.then(|| name.to_owned()),
                    restart,
                ),
                Err(e) => (tool_err(&e), None, false),
            }
        }
        "list_context_menus" => {
            let report = ContextMenuScanner::new(reg, env).scan_all();
            let scope_filter = match args.get("scope").and_then(Value::as_str).map(str::trim) {
                None | Some("") | Some("all") => None,
                Some(raw) => match parse_scope_arg(raw) {
                    Some(sc) => Some(sc),
                    None => {
                        return (
                            tool_err(&format!(
                                "Unsupported scope '{raw}'. Valid values: file, directory, directory_bg, folder, drive, desktop_bg, win11_modern, shell_new, send_to"
                            )),
                            None,
                            false,
                        );
                    }
                },
            };
            let query = args
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            let only_third_party = args
                .get("only_third_party")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let only_disabled = args
                .get("only_disabled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let only_dead = args
                .get("only_dead")
                .and_then(Value::as_bool)
                .unwrap_or(false);

            let mut matched = Vec::new();
            for e in &report.entries {
                if let Some(sc) = scope_filter {
                    if e.scope != sc {
                        continue;
                    }
                }
                if only_third_party && e.protection != ProtectionLevel::ThirdParty {
                    continue;
                }
                if only_disabled && e.status.is_enabled() {
                    continue;
                }
                if only_dead && !e.is_dead_entry {
                    continue;
                }
                let localized = known_localized_title(e, true)
                    .map(str::to_string)
                    .unwrap_or_else(|| e.display_name.clone());
                if !query.is_empty() {
                    let hit = localized.to_ascii_lowercase().contains(&query)
                        || e.display_name.to_ascii_lowercase().contains(&query)
                        || e.source_app.to_ascii_lowercase().contains(&query)
                        || e.raw_name.to_ascii_lowercase().contains(&query)
                        || e.registry_path.to_ascii_lowercase().contains(&query);
                    if !hit {
                        continue;
                    }
                }
                matched.push(json!({
                    "id": e.id,
                    "display_name": localized,
                    "raw_name": e.raw_name,
                    "source_app": e.source_app,
                    "scope": e.scope.as_str(),
                    "kind": e.kind.as_str(),
                    "enabled": e.status.is_enabled(),
                    "status": e.status.as_str(),
                    "protection": e.protection.as_str(),
                    "is_dead": e.is_dead_entry,
                    "registry_path": e.registry_path,
                    "clsid": e.clsid,
                    "applies_to": e.item_type_filter,
                    "shared_block_read_only": e.shared_block_read_only(),"switch_id":crate::management::switch(e),"app_id":crate::management::identify(e).id,
                    "visibility": "not_observed",
                    "command": e.command,
                    "icon_location": e.icon_location,
                    "extended_shift_only": e.extended_shift_only,
                    "position": e.position,
                }));
            }
            match manage::page(args, matched) {
                Ok(mut p) => {
                    p["summary"] = json!(report.summary);
                    (tool_ok_json(&p), None, false)
                }
                Err(e) => (tool_err(&e), None, false),
            }
        }
        "toggle_context_menu" => {
            let Some(id) = args.get("id").and_then(Value::as_str) else {
                return (tool_err("Missing required parameter: id"), None, false);
            };
            let Some(enabled) = args.get("enabled").and_then(Value::as_bool) else {
                return (tool_err("Missing required parameter: enabled"), None, false);
            };
            let report = ContextMenuScanner::new(reg, env).scan_all();
            let Some(entry) = report.entries.iter().find(|e| e.id == id).cloned() else {
                return (tool_err(&format!("Entry not found: {id}")), None, false);
            };
            let peers = crate::management::peers(&report, &entry);
            if peers
                .iter()
                .any(|p| p.protection == ProtectionLevel::SystemCritical)
            {
                return (tool_err("Protected switch"), None, false);
            }
            if args["confirm"] != true
                && (peers.len() > 1
                    || enabled
                        && snapshots
                            .guard_book()
                            .map_or(true, |b| b.rules.iter().any(|r| r.covers(&entry))))
            {
                return (
                    tool_err("Review get_menu_dependencies and confirm shared or guarded changes"),
                    None,
                    false,
                );
            }
            let mut engine = MutationEngine::new(reg, snapshots).with_sendto(sendto);
            let res = if enabled {
                engine.enable_entry(&entry)
            } else {
                engine.disable_entry(&entry)
            };
            match res {
                Ok(out) => (
                    tool_ok_json(&json!({
                        "snapshot_id": out.snapshot_id,
                        "action": out.action,
                        "requires_explorer_restart": out.requires_explorer_restart
                    })),
                    Some(out.action),
                    out.requires_explorer_restart,
                ),
                Err(e) => (tool_err(&e.to_string()), None, false),
            }
        }
        "create_custom_menu" => {
            let Some(display_name) = args.get("display_name").and_then(Value::as_str) else {
                return (
                    tool_err("Missing required parameter: display_name"),
                    None,
                    false,
                );
            };
            let Some(scope_raw) = args.get("scope").and_then(Value::as_str) else {
                return (tool_err("Missing required parameter: scope"), None, false);
            };
            let Some(scope) = parse_scope_arg(scope_raw) else {
                return (
                    tool_err(&format!("Unsupported scope: {scope_raw}")),
                    None,
                    false,
                );
            };
            let Some(command) = args.get("command").and_then(Value::as_str) else {
                return (tool_err("Missing required parameter: command"), None, false);
            };
            let icon_location = args
                .get("icon_location")
                .and_then(Value::as_str)
                .map(str::to_string);
            let extended_shift_only = args
                .get("extended_shift_only")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let position =
                CustomMenuPosition::from_reg_value(args.get("position").and_then(Value::as_str));
            let spec = CustomMenuSpec {
                scope,
                display_name: display_name.to_string(),
                command: command.to_string(),
                icon_location,
                extended_shift_only,
                position,
            };
            let mut engine = MutationEngine::new(reg, snapshots).with_sendto(sendto);
            match engine.create_custom_shell_entry(&spec) {
                Ok(out) => (
                    tool_ok_json(&json!({
                        "snapshot_id": out.snapshot_id,
                        "action": out.action,
                        "requires_explorer_restart": out.requires_explorer_restart
                    })),
                    Some(out.action),
                    out.requires_explorer_restart,
                ),
                Err(e) => (tool_err(&e.to_string()), None, false),
            }
        }
        "update_custom_menu" => {
            let Some(id) = args.get("id").and_then(Value::as_str) else {
                return (tool_err("Missing required parameter: id"), None, false);
            };
            let Some(display_name) = args.get("display_name").and_then(Value::as_str) else {
                return (
                    tool_err("Missing required parameter: display_name"),
                    None,
                    false,
                );
            };
            let Some(command) = args.get("command").and_then(Value::as_str) else {
                return (tool_err("Missing required parameter: command"), None, false);
            };
            let report = ContextMenuScanner::new(reg, env).scan_all();
            let Some(entry) = report.entries.into_iter().find(|e| e.id == id) else {
                return (tool_err(&format!("Entry not found: {id}")), None, false);
            };
            let icon_location = match args.get("icon_location") {
                Some(Value::String(s)) => (!s.trim().is_empty()).then(|| s.clone()),
                _ => entry.icon_location.clone(),
            };
            let extended_shift_only = args
                .get("extended_shift_only")
                .and_then(Value::as_bool)
                .unwrap_or(entry.extended_shift_only);
            let position = match args.get("position").and_then(Value::as_str) {
                Some(p) => CustomMenuPosition::from_reg_value(Some(p)),
                None => CustomMenuPosition::from_reg_value(entry.position.as_deref()),
            };
            let spec = CustomMenuSpec {
                scope: entry.scope,
                display_name: display_name.to_string(),
                command: command.to_string(),
                icon_location,
                extended_shift_only,
                position,
            };
            let mut engine = MutationEngine::new(reg, snapshots).with_sendto(sendto);
            match engine.update_custom_shell_entry(&entry, &spec) {
                Ok(out) => (
                    tool_ok_json(&json!({
                        "snapshot_id": out.snapshot_id,
                        "action": out.action,
                        "requires_explorer_restart": out.requires_explorer_restart
                    })),
                    Some(out.action),
                    out.requires_explorer_restart,
                ),
                Err(e) => (tool_err(&e.to_string()), None, false),
            }
        }
        "add_sendto_shortcut" => {
            let Some(display_name) = args.get("display_name").and_then(Value::as_str) else {
                return (
                    tool_err("Missing required parameter: display_name"),
                    None,
                    false,
                );
            };
            let Some(target_path) = args.get("target_path").and_then(Value::as_str) else {
                return (
                    tool_err("Missing required parameter: target_path"),
                    None,
                    false,
                );
            };
            let arguments = args.get("arguments").and_then(Value::as_str).unwrap_or("");
            let mut engine = MutationEngine::new(reg, snapshots).with_sendto(sendto);
            match engine.add_sendto_shortcut(display_name, target_path, arguments) {
                Ok(out) => (
                    tool_ok_json(&json!({
                        "snapshot_id": out.snapshot_id,
                        "action": out.action
                    })),
                    Some(out.action),
                    false,
                ),
                Err(e) => (tool_err(&e.to_string()), None, false),
            }
        }
        "delete_context_menu" => {
            if args.get("confirm").and_then(Value::as_bool) != Some(true) {
                return (
                    tool_err("Deletion aborted: set confirm=true after confirming with the user."),
                    None,
                    false,
                );
            }
            let Some(id) = args.get("id").and_then(Value::as_str) else {
                return (tool_err("Missing required parameter: id"), None, false);
            };
            let report = ContextMenuScanner::new(reg, env).scan_all();
            let Some(entry) = report.entries.into_iter().find(|e| e.id == id) else {
                return (tool_err(&format!("Entry not found: {id}")), None, false);
            };
            let mut engine = MutationEngine::new(reg, snapshots).with_sendto(sendto);
            match engine.delete_entry(&entry) {
                Ok(out) => (
                    tool_ok_json(&json!({
                        "snapshot_id": out.snapshot_id,
                        "action": out.action,
                        "requires_explorer_restart": out.requires_explorer_restart
                    })),
                    Some(out.action),
                    out.requires_explorer_restart,
                ),
                Err(e) => (tool_err(&e.to_string()), None, false),
            }
        }
        "clean_dead_entries" => {
            if args.get("confirm").and_then(Value::as_bool) != Some(true) {
                return (
                    tool_err("Cleanup aborted: set confirm=true after confirming with the user."),
                    None,
                    false,
                );
            }
            let report = ContextMenuScanner::new(reg, env).scan_all();
            let mut engine = MutationEngine::new(reg, snapshots).with_sendto(sendto);
            match engine.clean_dead_entries(&report.entries) {
                Ok(out) => (
                    tool_ok_json(&json!({
                        "snapshot_id": out.snapshot_id,
                        "action": out.action,
                        "affected_count": out.affected_count,
                        "requires_explorer_restart": out.requires_explorer_restart
                    })),
                    Some(out.action),
                    out.requires_explorer_restart,
                ),
                Err(e) => (tool_err(&e.to_string()), None, false),
            }
        }
        "set_win11_menu_style" => {
            let style = args.get("style").and_then(Value::as_str).unwrap_or("");
            let enable_classic = match style {
                "classic" => true,
                "modern" => false,
                _ => {
                    return (
                        tool_err("Parameter 'style' must be 'classic' or 'modern'."),
                        None,
                        false,
                    );
                }
            };
            let mut engine = MutationEngine::new(reg, snapshots).with_sendto(sendto);
            match engine.set_win11_classic_menu(enable_classic) {
                Ok(out) => (
                    tool_ok_json(&json!({
                        "snapshot_id": out.snapshot_id,
                        "action": out.action,
                        "requires_explorer_restart": true
                    })),
                    Some(out.action),
                    true,
                ),
                Err(e) => (tool_err(&e.to_string()), None, false),
            }
        }
        "list_snapshots" => {
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(20)
                .clamp(1, 100) as usize;
            match snapshots.list() {
                Ok(list) => {
                    let book = snapshots.guard_book().ok();
                    let items: Vec<Value> = list
                        .into_iter()
                        .take(limit)
                        .map(|r| {
                            let (before, after) = r.resolved_before_after(true);
                            json!({
                                "id": r.id,
                                "timestamp": r.format_timestamp(crate::snapshot::local_offset(r.created_unix_secs)),
                                "action": r.action,
                                "target_name": r.target_name,
                                "before": before,
                                "after": after,
                                "rolled_back":r.rolled_back,"origin":r.origin,"quick_undo":book.as_ref().is_some_and(|b|r.quick_undo(b)),
                                "pending":r.pending(),"undoable":book.as_ref().is_some_and(|b|r.undoable(b)),
                                "rules_expired":book.as_ref().is_some_and(|b|r.expired(b)),
                                "reg_backup_file": r.reg_backup_file,
                            })
                        })
                        .collect();
                    (tool_ok_json(&json!({ "snapshots": items })), None, false)
                }
                Err(e) => (tool_err(&e.to_string()), None, false),
            }
        }
        "rollback_snapshot" => {
            let mut engine = MutationEngine::new(reg, snapshots).with_sendto(sendto);
            if let Some(dir) = scripts_dir {
                engine = engine.with_scripts_dir(dir.to_path_buf());
            }
            if args
                .get("snapshot_id")
                .is_some_and(|id| id.as_str().is_none_or(|v| v.trim().is_empty()))
            {
                return (tool_err("Invalid snapshot_id"), None, false);
            }
            let res = match args.get("snapshot_id").and_then(Value::as_str) {
                Some(id) if !id.trim().is_empty() => engine.rollback_snapshot(id.trim()),
                _ => engine.rollback_latest(),
            };
            match res {
                Ok(rec) => (
                    tool_ok_json(&json!({
                        "rolled_back_id": rec.id,
                        "action": rec.action,
                        "requires_explorer_restart": true
                    })),
                    Some(format!("回滚快照: {}", rec.action)),
                    true,
                ),
                Err(e) => (tool_err(&e.to_string()), None, false),
            }
        }
        "list_templates" => {
            let report = ContextMenuScanner::new(reg, env).scan_all();
            let items: Vec<Value> = crate::templates::builtin_templates()
                .into_iter()
                .map(|t| {
                    let state = crate::templates::template_install_state(&t, &report);
                    json!({
                        "id": t.id,
                        "name_zh": t.name_zh,
                        "name_en": t.name_en,
                        "desc_zh": t.desc_zh,
                        "desc_en": t.desc_en,
                        "category": t.category,
                        "scopes": t.scopes_summary(true),
                        "shift_only": t.shift_only_by_default,
                        "state": state,
                        "installed": state.is_installed(),
                    })
                })
                .collect();
            (tool_ok_json(&json!({ "templates": items })), None, false)
        }
        "apply_template" => {
            let Some(tid) = args.get("template_id").and_then(Value::as_str) else {
                return (
                    tool_err("Missing required parameter: template_id"),
                    None,
                    false,
                );
            };
            let Some(install) = args.get("install").and_then(Value::as_bool) else {
                return (tool_err("Missing required parameter: install"), None, false);
            };
            let zh = args
                .get("lang")
                .and_then(Value::as_str)
                .map(|s| !s.eq_ignore_ascii_case("en"))
                .unwrap_or(true);
            let Some(tpl) = crate::templates::find_template(tid) else {
                return (
                    tool_err(&format!("Unknown template_id: {tid}")),
                    None,
                    false,
                );
            };
            let mut engine = MutationEngine::new(reg, snapshots).with_sendto(sendto);
            if let Some(dir) = scripts_dir {
                engine = engine.with_scripts_dir(dir.to_path_buf());
            }
            let res = if install {
                engine.install_template(&tpl, env, zh)
            } else {
                engine.uninstall_template(&tpl, zh)
            };
            match res {
                Ok(out) => (
                    tool_ok_json(&json!({
                        "snapshot_id": out.snapshot_id,
                        "action": out.action,
                        "affected_count": out.affected_count
                    })),
                    Some(out.action),
                    out.requires_explorer_restart,
                ),
                Err(e) => (tool_err(&e.to_string()), None, false),
            }
        }
        "export_preset" => {
            let report = ContextMenuScanner::new(reg, env).scan_all();
            let bundle = crate::preset::export_preset(&report, env!("CARGO_PKG_VERSION"));
            match serde_json::to_value(&bundle) {
                Ok(val) => (tool_ok_json(&val), None, false),
                Err(e) => (
                    tool_err(&format!("Serialize preset failed: {e}")),
                    None,
                    false,
                ),
            }
        }
        "preview_preset" => {
            let Some(preset_val) = args.get("preset") else {
                return (tool_err("Missing required parameter: preset"), None, false);
            };
            let bundle: crate::preset::PresetBundle =
                match serde_json::from_value(preset_val.clone()) {
                    Ok(b) => b,
                    Err(e) => return (tool_err(&format!("Invalid preset JSON: {e}")), None, false),
                };
            let report = ContextMenuScanner::new(reg, env).scan_all();
            if let Err(e) = bundle.validate() {
                return (tool_err(&e), None, false);
            }
            let plan = crate::preset::preview_preset_import(&bundle, &report);
            match serde_json::to_value(&plan) {
                Ok(val) => (tool_ok_json(&val), None, false),
                Err(e) => (
                    tool_err(&format!("Serialize plan failed: {e}")),
                    None,
                    false,
                ),
            }
        }
        other => (tool_err(&format!("Unknown tool: {other}")), None, false),
    }
}

fn parse_scope_arg(raw: &str) -> Option<MenuScope> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "file" | "all_files" | "allfiles" | "*" => Some(MenuScope::AllFiles),
        "directory" | "dir" => Some(MenuScope::Directory),
        "directory_bg"
        | "directory_background"
        | "directorybackground"
        | "dir_bg"
        | "background" => Some(MenuScope::DirectoryBackground),
        "folder" => Some(MenuScope::Folder),
        "drive" => Some(MenuScope::Drive),
        "desktop_bg" | "desktop_background" | "desktopbackground" | "desktop" => {
            Some(MenuScope::DesktopBackground)
        }
        "win11_modern" | "win11modern" | "win11" | "modern" => Some(MenuScope::Win11Modern),
        "shell_new" | "shellnew" | "new" => Some(MenuScope::ShellNew),
        "send_to" | "sendto" => Some(MenuScope::SendTo),
        _ => None,
    }
}

fn jsonrpc_ok(id: Option<Value>, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id.unwrap_or(Value::Null),
        "result": result
    })
}

fn jsonrpc_error(id: Option<Value>, code: i32, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id.unwrap_or(Value::Null),
        "error": {
            "code": code,
            "message": message
        }
    })
}

fn tool_ok_json(payload: &Value) -> Value {
    let text = serde_json::to_string_pretty(payload).unwrap_or_else(|_| payload.to_string());
    json!({
        "content": [
            { "type": "text", "text": text }
        ],
        "isError": false
    })
}

fn tool_err(msg: &str) -> Value {
    json!({
        "content": [
            { "type": "text", "text": msg }
        ],
        "isError": true
    })
}

fn valid_arguments(name: &str, args: &Value) -> bool {
    let Some(fields) = args.as_object() else {
        return false;
    };
    let defs = definitions(Access::Advanced);
    let Some(def) = defs.as_array().unwrap().iter().find(|d| d["name"] == name) else {
        return false;
    };
    let schema = &def["inputSchema"];
    if schema["required"]
        .as_array()
        .is_some_and(|r| r.iter().any(|k| !fields.contains_key(k.as_str().unwrap())))
    {
        return false;
    }
    fields.iter().all(|(k, v)| {
        let rule = &schema["properties"][k];
        if rule["enum"]
            .as_array()
            .is_some_and(|choices| !choices.contains(v))
        {
            return false;
        }
        match rule["type"].as_str() {
            Some("string") => v
                .as_str()
                .is_some_and(|s| s.len() <= 8192 && !s.chars().any(char::is_control)),
            Some("integer") => v.as_u64().is_some_and(|n| n > 0 || k == "offset"),
            Some("array") => v.as_array().is_some_and(|a| {
                !a.is_empty()
                    && a.len() <= 1024
                    && a.iter().all(|id| {
                        id.as_str().is_some_and(|s| {
                            !s.is_empty() && s.len() <= 1024 && !s.chars().any(char::is_control)
                        })
                    })
            }),
            Some("boolean") => v.is_boolean(),
            Some("object") => v.is_object(),
            _ => false,
        }
    })
}
#[test]
fn schemas_reject_wrong_types() {
    for d in definitions(Access::Advanced).as_array().unwrap() {
        assert!(!valid_arguments(
            d["name"].as_str().unwrap(),
            &json!({"unknown":true})
        ))
    }
    assert!(!valid_arguments(
        "rollback_snapshot",
        &json!({"snapshot_id":42})
    ));
    assert!(!valid_arguments(
        "delete_context_menu",
        &json!({"id":"test","confirm":"true"})
    ));
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::RegistryHive;
    use crate::registry::{MemoryEnv, MemoryRegistry, RegistryView};
    use crate::sendto::MemorySendToStore;
    use crate::snapshot::MemorySnapshotStore;

    #[test]
    fn mcp_initialize_list_create_and_rollback_end_to_end() {
        let mut reg = MemoryRegistry::new();
        let mut env = MemoryEnv::new();
        env.add_existing_path(r"%SystemRoot%\System32\notepad.exe");
        let mut snaps = MemorySnapshotStore::new();
        let mut sendto = MemorySendToStore::default();

        // 1. Initialize handshake
        let init = dispatch(
            &json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}),
            &mut reg,
            &env,
            &mut snaps,
            &mut sendto,
            None,
            Access::Advanced,
        );
        let init_resp = init.response.expect("init response");
        assert_eq!(init_resp["result"]["serverInfo"]["name"], MCP_SERVER_NAME);

        // 2. List tools
        let tools = dispatch(
            &json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
            &mut reg,
            &env,
            &mut snaps,
            &mut sendto,
            None,
            Access::Advanced,
        );
        let list = tools.response.unwrap()["result"]["tools"]
            .as_array()
            .cloned()
            .unwrap();
        assert_eq!(list.len(), 38);

        // 3. Create custom menu via MCP
        let create = dispatch(
            &json!({
                "jsonrpc":"2.0",
                "id":3,
                "method":"tools/call",
                "params":{
                    "name":"create_custom_menu",
                    "arguments":{"confirm":true,
                        "display_name":"用 VSCode 打开",
                        "scope":"file",
                        "command":"\"C:\\\\Apps\\\\Code.exe\" \"%1\"",
                        "position":"top"
                    }
                }
            }),
            &mut reg,
            &env,
            &mut snaps,
            &mut sendto,
            None,
            Access::Advanced,
        );
        assert!(create.mutated_action.is_some());
        assert_eq!(create.response.unwrap()["result"]["isError"], false);
        assert_eq!(
            reg.subkeys(RegistryHive::Hkcu, r"Software\Classes\*\shell")
                .len(),
            1
        );

        // 4. Rollback via MCP
        let rb = dispatch(
            &json!({
                "jsonrpc":"2.0",
                "id":4,
                "method":"tools/call",
                "params":{"name":"rollback_snapshot","arguments":{"confirm":true}}
            }),
            &mut reg,
            &env,
            &mut snaps,
            &mut sendto,
            None,
            Access::Advanced,
        );
        assert_eq!(rb.response.unwrap()["result"]["isError"], false);
        assert!(reg
            .subkeys(RegistryHive::Hkcu, r"Software\Classes\*\shell")
            .is_empty());

        // 5. List & apply built-in template via MCP, then export preset
        let tpls = dispatch(
            &json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"list_templates","arguments":{}}}),
            &mut reg,
            &env,
            &mut snaps,
            &mut sendto,
            None,
            Access::Advanced,
        );
        assert_eq!(tpls.response.unwrap()["result"]["isError"], false);

        let inst = dispatch(
            &json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"apply_template","arguments":{"confirm":true,"template_id":"open_in_notepad","install":true,"lang":"zh"}}}),
            &mut reg,
            &env,
            &mut snaps,
            &mut sendto,
            None,
            Access::Advanced,
        );
        assert_eq!(inst.response.unwrap()["result"]["isError"], false);
        assert!(reg.key_exists(
            RegistryHive::Hkcu,
            r"Software\Classes\*\shell\frcm_tpl_open_in_notepad"
        ));

        let exp = dispatch(
            &json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"export_preset","arguments":{}}}),
            &mut reg,
            &env,
            &mut snaps,
            &mut sendto,
            None,
            Access::Advanced,
        );
        assert_eq!(exp.response.unwrap()["result"]["isError"], false);
    }
}
