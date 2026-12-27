use super::*;
use crate::{
    guard, management as mg,
    mutation::batch::{self, Action},
};

#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Access {
    #[default]
    ReadOnly,
    Standard,
    Advanced,
}
pub(super) fn required(n: &str) -> Access {
    match n {
        "list_guard_rules"
        | "inspect_menu"
        | "list_context_menus"
        | "list_snapshots"
        | "list_templates"
        | "export_preset"
        | "preview_preset"
        | "list_menu_apps"
        | "get_app_menus"
        | "get_menu_changes"
        | "preview_batch_operation"
        | "diagnose_menu"
        | "get_guard_health"
        | "get_guard_events"
        | "get_menu_dependencies" => Access::ReadOnly,
        "toggle_context_menu"
        | "set_guard_rule"
        | "remove_guard_rule"
        | "check_guard_rules"
        | "apply_batch_operation" => Access::Standard,
        _ => Access::Advanced,
    }
}
pub(super) fn permitted(n: &str, a: &Value, access: Access) -> bool {
    access >= required(n) && (required(n) != Access::Advanced || a["confirm"] == true)
}
pub(super) fn definitions(mut list: Value, access: Access) -> Value {
    let defs = list.as_array_mut().unwrap();
    let id = json!({"type":"string"});
    let page = json!({"offset":{"type":"integer"},"limit":{"type":"integer"},"revision":{"type":"string"}});
    let mut batch = json!({"ids":{"type":"array","items":{"type":"string"},"maxItems":1024,"minItems":1},"action":{"type":"string","enum":["disable","enable","disable_auto","auto","notify","remove"]}});
    let mut add = |name: &str, desc: &str, mut properties: Value, keys: &[&str], paged: bool| {
        if paged {
            properties
                .as_object_mut()
                .unwrap()
                .extend(page.as_object().unwrap().clone());
        }
        defs.push(json!({"name":name,"description":desc,"inputSchema":{"type":"object","properties":properties,"required":keys}}))
    };
    add(
        "list_menu_apps",
        "Local software groups with evidence, entry and switch counts.",
        json!({}),
        &[],
        true,
    );
    add(
        "get_app_menus",
        "List registrations by exact app_id.",
        json!({"app_id":id}),
        &["app_id"],
        true,
    );
    add(
        "get_menu_changes",
        "Differences against the accepted baseline or previous distinct scan.",
        json!({"against":{"type":"string","enum":["baseline","previous"]}}),
        &[],
        true,
    );
    add(
        "preview_batch_operation",
        "Read-only. Review peer IDs, exclusions and token before applying.",
        batch.clone(),
        &["ids", "action"],
        false,
    );
    batch["token"] = id.clone();
    batch["confirm"] = json!({"type":"boolean"});
    add(
        "apply_batch_operation",
        "Apply only a matching live preview after confirmation.",
        batch,
        &["ids", "action", "token", "confirm"],
        false,
    );
    add(
        "get_menu_dependencies",
        "Find shared controls for this entry.",
        json!({"id":id}),
        &["id"],
        false,
    );
    add(
        "diagnose_menu",
        "Compare registration to a classic popup or Arke cache. Modern visibility remains unknown.",
        json!({"id":id,"sample":{"type":"string","enum":["explorer","folder","file","image","video","zip","arke_folder","arke_all"]}}),
        &["id"],
        false,
    );
    add(
        "get_guard_health",
        "Read-only live guard match. Does not write, log, or retry.",
        json!({}),
        &[],
        false,
    );
    add(
        "get_guard_events",
        "Local guard activity and aggregate counts.",
        json!({"days":{"type":"integer","enum":[7,30]},"query":id}),
        &[],
        true,
    );
    defs.retain(|d| access >= required(d["name"].as_str().unwrap()));
    for d in defs {
        let n = d["name"].as_str().unwrap().to_string();
        let schema = &mut d["inputSchema"];
        if n == "list_context_menus" {
            schema["properties"]
                .as_object_mut()
                .unwrap()
                .extend(page.as_object().unwrap().clone())
        }
        if required(&n) == Access::Advanced {
            schema["properties"]["confirm"] =
                json!({"type":"boolean","description":"Explicit confirmation required"});
            if schema["required"].is_null() {
                schema["required"] = json!([]);
            }
            if !schema["required"]
                .as_array()
                .unwrap()
                .contains(&json!("confirm"))
            {
                schema["required"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!("confirm"));
            }
        }
        schema["additionalProperties"] = json!(false);
    }
    list
}
pub(super) fn page(a: &Value, items: Vec<Value>) -> Result<Value, String> {
    let revision = mg::revision(&items).map_err(|e| e.to_string())?;
    let offset = a["offset"].as_u64().unwrap_or(0) as usize;
    if offset > items.len()
        || ((offset > 0 || a.get("revision").is_some()) && a["revision"] != revision)
    {
        return Err("Scan changed or missing revision. Restart pagination.".into());
    }
    let limit = a["limit"].as_u64().unwrap_or(50).min(200) as usize;
    let total = items.len();
    let items: Vec<_> = items.into_iter().skip(offset).take(limit).collect();
    let next = offset + items.len();
    Ok(
        json!({"revision":revision,"offset":offset,"total_matched":total,"returned":items.len(),"next_offset":(next<total).then_some(next),"items":items}),
    )
}

pub(super) fn run<R: RegistryStore, E: SystemEnvView, S: SnapshotStore>(
    name: &str,
    a: &Value,
    reg: &mut R,
    env: &E,
    s: &mut S,
    tickets: &batch::Tickets,
) -> Result<(Value, bool), String> {
    let err = |e: crate::MutationError| e.to_string();
    let b = s.guard_book().map_err(err)?;
    let report = ContextMenuScanner::new(reg, env).scan_all();
    let id = a["id"].as_str().unwrap_or_default();
    let payload = match name {
        "list_menu_apps" => page(
            a,
            mg::groups(&report, &b).iter().map(|g| json!(g)).collect(),
        )?,
        "get_app_menus" => page(
            a,
            report
                .entries
                .iter()
                .filter(|e| a["app_id"] == mg::identify(e).id)
                .map(|e| json!(e))
                .collect(),
        )?,
        "get_menu_changes" => {
            let history = s.history().map_err(err)?;
            let new = mg::capture(&report);
            let mut p = page(
                a,
                history
                    .compare(&new, a["against"] == "previous")
                    .iter()
                    .map(|x| json!(x))
                    .collect(),
            )?;
            p["has_baseline"] = json!(history.baseline.is_some());
            p
        }
        "get_menu_dependencies" | "diagnose_menu" => {
            let e = report
                .entries
                .iter()
                .find(|e| e.id == id)
                .ok_or("Missing entry")?;
            let mut v = json!({"id":id,"configured":e.status.as_str(),"app":mg::identify(e),"shared_switch":mg::switch(e),"peers":mg::peers(&report,e),"read_only":!e.can_toggle(),"guard":b.rules.iter().find(|r|r.covers(e)).map(|r|&r.id),"modern_visibility":"unknown"});
            if let Some(sample) = a["sample"].as_str() {
                let labels = env.menu_labels(sample)?;
                let hit = labels.iter().any(|label| {
                    label.eq_ignore_ascii_case(&e.display_name)
                        || known_localized_title(e, true).is_some_and(|t| t == label)
                });
                v["observation"] = json!({"sample":sample,"cache_only":sample.starts_with("arke_"),"caption_match":hit,"labels":labels,"conclusive":false})
            }
            v
        }
        "get_guard_health" => {
            let mut rules = vec![];
            for r in &b.rules {
                let current = match report.entries.iter().find(|e| e.id == r.id) {
                    None => "missing",
                    Some(e) if !r.verified(reg, e).map_err(err)? => "review",
                    Some(e) if !e.status.is_enabled() => "protected",
                    Some(_) if r.until.is_some_and(|t| t == 0 || t > guard::now()) => "allowed",
                    Some(_) => "returned",
                };
                rules.push(json!({"id":r.id,"name":r.name,"policy":r.policy,"stored":r.state,"current":current,"until":r.until,"count":r.count}));
            }
            json!({"rules":rules,"watching":b.watching.keys().collect::<Vec<_>>(),"next_check_secs":b.delay(guard::now())})
        }
        "get_guard_events" => {
            let days = a["days"].as_u64().unwrap_or(7);
            let now = guard::now();
            let q = a["query"].as_str().unwrap_or_default().to_lowercase();
            let mut p = page(
                a,
                b.events
                    .iter()
                    .filter(|e| {
                        now.saturating_sub(e.time) <= days * 86400
                            && format!("{} {}", e.id, e.state).to_lowercase().contains(&q)
                    })
                    .map(|e| json!(e))
                    .collect(),
            )?;
            p["stats"] = b.stats(now, days);
            p
        }
        "preview_batch_operation" | "apply_batch_operation" => {
            let action: Action =
                serde_json::from_value(a["action"].clone()).map_err(|e| e.to_string())?;
            let ids: Vec<String> =
                serde_json::from_value(a["ids"].clone()).map_err(|e| e.to_string())?;
            if name == "preview_batch_operation" {
                json!(batch::preview_in(reg, &b, &report, action, &ids, tickets).map_err(err)?)
            } else {
                if a["confirm"] != true {
                    return Err("Confirmation required".into());
                }
                let out = MutationEngine::new(reg, s)
                    .apply_in(
                        &report,
                        action,
                        &ids,
                        a["token"].as_str().unwrap_or_default(),
                        tickets,
                    )
                    .map_err(err)?;
                return Ok((
                    json!({"snapshot_id":out.snapshot_id,"affected":out.affected_count}),
                    out.requires_explorer_restart,
                ));
            }
        }
        _ => return Err("Unknown tool".into()),
    };
    Ok((payload, false))
}
