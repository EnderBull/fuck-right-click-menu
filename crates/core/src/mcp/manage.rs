use super::*;
use crate::{
    guard, management as mg,
    mutation::batch::{self, Action},
};

#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Access {
    #[default]
    ReadOnly,
    Suggest,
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
        | "resolve_menu_labels"
        | "explain_menu_visibility"
        | "get_cleanup_suggestions"
        | "get_app_guard_stats"
        | "find_guard_replacements"
        | "preview_guard_migration"
        | "get_upgrade_readiness"
        | "get_menu_dependencies" => Access::ReadOnly,
        "apply_guard_migration"
        | "toggle_context_menu"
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
    add(
        "resolve_menu_labels",
        "Resolve 1-64 menu captions to possible IDs. Never authorizes changes.",
        json!({"labels":{"type":"array","items":{"type":"string"},"minItems":1,"maxItems":64}}),
        &["labels"],
        false,
    );
    add(
        "explain_menu_visibility",
        "Explain registration, shared control and inconclusive sample evidence.",
        json!({"id":id,"sample":{"type":"string","enum":["explorer","arke_folder","arke_all"]}}),
        &["id"],
        false,
    );
    add(
        "get_cleanup_suggestions",
        "Review optional third-party actions. Nothing is selected.",
        json!({"profile":{"type":"string","enum":["light","daily","developer","minimal"]}}),
        &["profile"],
        true,
    );
    add(
        "get_app_guard_stats",
        "Rank guard events by current software attribution.",
        json!({"days":{"type":"integer","enum":[7,30]}}),
        &[],
        false,
    );
    add(
        "find_guard_replacements",
        "Find candidates, including enabled ones. Disable only after manual review.",
        json!({"from":id}),
        &[],
        true,
    );
    add(
        "preview_guard_migration",
        "Review a replacement that is already disabled.",
        json!({"from":id,"to":id}),
        &["from", "to"],
        false,
    );
    add(
        "apply_guard_migration",
        "Confirm the reviewed rule replacement. No registry command is taken from the client.",
        json!({"from":id,"to":id,"token":id,"confirm":{"type":"boolean"}}),
        &["from", "to", "token", "confirm"],
        false,
    );
    add(
        "get_upgrade_readiness",
        "Read upgrade checks without creating a backup.",
        json!({}),
        &[],
        false,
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
    use crate::{governance as gov, guard::transfer as tr};
    let payload = match name {
        "resolve_menu_labels" => {
            let labels = a["labels"].as_array().ok_or("Expected labels")?;
            if labels.len() > 64
                || labels.iter().any(|v| {
                    v.as_str()
                        .is_none_or(|s| s.trim().is_empty() || s.chars().count() > 256)
                })
            {
                return Err("At most 64 nonblank captions of 256 characters each".into());
            }
            let index = gov::Index::new(&report);
            let mut matches = vec![];
            let mut total = 0;
            for s in labels {
                let hit = index.resolve(s.as_str().unwrap_or_default());
                total += hit.ids.len();
                if total > 2048 {
                    return Err("Too many candidates. Narrow the labels.".into());
                }
                matches.push(hit);
            }
            json!({"matches":matches})
        }
        "explain_menu_visibility" => {
            let index = gov::Index::new(&report);
            let e = index.by_id.get(id).ok_or("Missing entry")?;
            let sample = a["sample"]
                .as_str()
                .map(|k| {
                    env.menu_labels(k)
                        .map(|v| gov::Observation::capture(k.starts_with("arke_"), &v))
                })
                .transpose()?;
            index.explain(
                e,
                &b,
                sample.as_ref().filter(|s| !s.cache),
                sample.as_ref().filter(|s| s.cache),
            )
        }
        "get_cleanup_suggestions" => page(
            a,
            gov::suggestions(
                &report,
                &b,
                serde_json::from_value(a["profile"].clone()).map_err(|_| "Invalid profile")?,
            )
            .iter()
            .map(|x| json!(x))
            .collect(),
        )?,
        "get_app_guard_stats" => {
            json!({"apps":tr::stats(&report,&b,a["days"].as_u64().unwrap_or(7),guard::now())})
        }
        "find_guard_replacements" => page(
            a,
            tr::candidates(reg, &b, &report, a["from"].as_str())
                .map_err(err)?
                .iter()
                .map(|x| json!(x))
                .collect(),
        )?,
        "preview_guard_migration" | "apply_guard_migration" => {
            let intent = tr::Intent::Move {
                from: a["from"].as_str().unwrap_or_default().into(),
                to: a["to"].as_str().unwrap_or_default().into(),
            };
            if name == "preview_guard_migration" {
                json!(tr::preview_in(reg, &b, &report, &intent, tickets).map_err(err)?)
            } else {
                if a["confirm"] != true {
                    return Err("Confirmation required".into());
                }
                let out = tr::apply_in(
                    reg,
                    s,
                    &intent,
                    a["token"].as_str().unwrap_or_default(),
                    tickets,
                )
                .map_err(err)?;
                json!({"snapshot_id":out.snapshot_id,"affected":out.affected_count})
            }
        }
        "get_upgrade_readiness" => {
            let mut u = s.upgrade_status().map_err(err)?;
            if guard::login_enabled(reg).map_err(err)? {
                u.sign_in = true;
                u.ready = false
            }
            json!(u)
        }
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
