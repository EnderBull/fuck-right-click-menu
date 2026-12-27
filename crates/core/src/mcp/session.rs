//! One lifetime per authenticated HTTP listener and token. Never persist arguments.
use super::*;
use std::{collections::BTreeMap, sync::Mutex};
const QUERY: &str = "get_operation_result";
const LIMIT: usize = 512;
const SUBMIT: &str = "submit_cleanup_proposal";
#[derive(Clone, PartialEq, Eq)]
pub struct Proposal {
    pub id: String,
    pub ids: Vec<String>,
    pub revision: String,
    created: std::time::Instant,
}
impl Proposal {
    pub fn fresh(&self) -> bool {
        self.created.elapsed().as_secs() < 300
    }
}
#[derive(Default)]
struct Inbox {
    current: Option<Proposal>,
    used: std::collections::BTreeSet<String>,
}
struct Receipt {
    digest: String,
    result: Option<Value>,
}

pub struct HttpSession {
    access: Access,
    tickets: Tickets,
    receipts: Mutex<BTreeMap<String, Receipt>>,
    inbox: Mutex<Inbox>,
}

fn reply(raw: &Value, result: Value) -> McpDispatchOutput {
    McpDispatchOutput {
        response: Some(jsonrpc_ok(raw.get("id").cloned(), result)),
        mutated_action: None,
        requires_explorer_restart: false,
    }
}
fn request_id(args: &Value) -> Option<&str> {
    args.get("request_id")?.as_str().filter(|id| {
        (8..=96).contains(&id.len())
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    })
}
fn call(raw: &Value) -> Option<&str> {
    if raw["method"] != "tools/call" || raw.get("id").is_none() {
        return None;
    }
    raw["params"]["name"].as_str()
}
impl HttpSession {
    pub fn new(access: Access) -> Self {
        Self {
            access,
            tickets: Tickets::default(),
            receipts: Mutex::default(),
            inbox: Mutex::default(),
        }
    }
    pub fn proposal(&self) -> Option<Proposal> {
        self.inbox
            .lock()
            .ok()?
            .current
            .as_ref()
            .filter(|p| p.fresh())
            .cloned()
    }
    pub fn dismiss(&self, id: &str) {
        if let Ok(mut q) = self.inbox.lock() {
            if q.current.as_ref().is_some_and(|p| p.id == id) {
                q.current = None
            }
        }
    }
    fn propose<R: RegistryStore, E: SystemEnvView, S: SnapshotStore>(
        &self,
        raw: &Value,
        reg: &R,
        env: &E,
        s: &S,
    ) -> Result<Value, String> {
        if self.access < Access::Suggest {
            return Err("Access denied".into());
        }
        let a = &raw["params"]["arguments"];
        let key = request_id(a).ok_or("Missing request_id")?;
        let items = a["ids"].as_array().ok_or("Missing ids")?;
        if a.as_object().map(|x| x.len()) != Some(2) || items.is_empty() || items.len() > 64 {
            return Err("Expected request_id and 1-64 IDs".into());
        }
        let ids: Vec<String> = items
            .iter()
            .map(|x| {
                x.as_str()
                    .filter(|i| {
                        !i.is_empty() && i.len() <= 1024 && !i.chars().any(char::is_control)
                    })
                    .map(String::from)
                    .ok_or("Invalid id")
            })
            .collect::<Result<_, _>>()?;
        let report = ContextMenuScanner::new(reg, env).scan_all();
        let idx = crate::governance::Index::new(&report);
        let b = s.guard_book().map_err(|e| e.to_string())?;
        if ids.iter().collect::<std::collections::BTreeSet<_>>().len() != ids.len()
            || ids.iter().any(|i| {
                !idx.by_id.get(i.as_str()).is_some_and(|e| {
                    idx.safe(e) && e.status.is_enabled() && !b.rules.iter().any(|r| r.covers(e))
                })
            })
        {
            return Err("Review unsupported, protected or duplicate IDs".into());
        }
        let revision =
            crate::management::revision(&(&report.entries, &b.rules)).map_err(|e| e.to_string())?;
        // Reserve IDs across both kinds of requests. Always lock receipts before inbox.
        let receipts = self.receipts.lock().map_err(|_| "Results unavailable")?;
        if receipts.contains_key(key) {
            return Err("request_id already used for a write".into());
        }
        let mut q = self.inbox.lock().map_err(|_| "Inbox unavailable")?;
        if q.current.as_ref().is_some_and(|p| p.fresh()) {
            if q.current
                .as_ref()
                .is_some_and(|p| p.id == key && p.ids == ids && p.revision == revision)
            {
                return Ok(json!({"pending":true}));
            }
            return Err("Another proposal is pending".into());
        }
        if q.used.len() >= 128 || !q.used.insert(key.into()) {
            return Err("Proposal limit or previously used ID".into());
        }
        q.current = Some(Proposal {
            id: key.into(),
            ids,
            revision,
            created: std::time::Instant::now(),
        });
        Ok(json!({"pending":true,"expires_in_seconds":300}))
    }
    /// No registry lock: a caller must be able to distinguish running and finished.
    pub fn query(&self, raw: &Value) -> Option<McpDispatchOutput> {
        if call(raw) != Some(QUERY) {
            return None;
        }
        let args = &raw["params"]["arguments"];
        let err = |s: &str| Some(reply(raw, tool_err(s)));
        if self.access < Access::Standard {
            return err("Access denied");
        }
        let Some(key) = request_id(args) else {
            return err("Invalid request_id");
        };
        if args.as_object()?.len() != 1 {
            return err("Invalid parameters");
        }
        let Ok(receipts) = self.receipts.lock() else {
            return err("Results unavailable");
        };
        let status = match receipts.get(key) {
            None => json!({"status":"unknown"}),
            Some(Receipt { result: None, .. }) => json!({"status":"running"}),
            Some(Receipt {
                result: Some(r), ..
            }) => json!({"status":"finished","result":r}),
        };
        Some(reply(raw, tool_ok_json(&status)))
    }
    pub fn handle<R: RegistryStore, E: SystemEnvView, S: SnapshotStore, T: SendToStore>(
        &self,
        raw: &Value,
        reg: &mut R,
        env: &E,
        s: &mut S,
        t: &mut T,
        dir: Option<&Path>,
    ) -> McpDispatchOutput {
        if let Some(out) = self.query(raw) {
            return out;
        }
        if call(raw) == Some(SUBMIT) {
            return reply(
                raw,
                match self.propose(raw, reg, env, s) {
                    Ok(v) => tool_ok_json(&v),
                    Err(e) => tool_err(&e),
                },
            );
        }
        let mut run =
            |req: &Value| dispatch_in(req, reg, env, s, t, dir, (self.access, &self.tickets));
        let Some(name) = call(raw).filter(|n| manage::required(n) > Access::ReadOnly) else {
            let mut out = run(raw);
            if raw["method"] == "tools/list" && self.access >= Access::Standard {
                if let Some(tools) = out
                    .response
                    .as_mut()
                    .and_then(|v| v["result"]["tools"].as_array_mut())
                {
                    let field = json!({"type":"string","pattern":"^[A-Za-z0-9_-]{8,96}$","description":"Unique ID for this write. Reuse only when retrying the identical call during this session."});
                    for tool in tools.iter_mut().filter(|d| {
                        manage::required(d["name"].as_str().unwrap_or_default()) > Access::ReadOnly
                    }) {
                        let schema = &mut tool["inputSchema"];
                        schema["properties"]["request_id"] = field.clone();
                        if !schema["required"].is_array() {
                            schema["required"] = json!([])
                        }
                        schema["required"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!("request_id"));
                    }
                    tools.push(json!({"name":QUERY,"description":"Look up a write in this HTTP session. Unknown does not prove failure.","inputSchema":{"type":"object","properties":{"request_id":field},"required":["request_id"],"additionalProperties":false}}));
                }
            }
            if raw["method"] == "tools/list" && self.access >= Access::Suggest {
                if let Some(list) = out
                    .response
                    .as_mut()
                    .and_then(|v| v.get_mut("result"))
                    .and_then(|r| r.get_mut("tools"))
                    .and_then(Value::as_array_mut)
                {
                    list.push(json!({"name":SUBMIT,"description":"Queue one suggestion for local review. Never applies a change. Expires after five minutes.","inputSchema":{"type":"object","properties":{"request_id":{"type":"string","pattern":"^[A-Za-z0-9_-]{8,96}$"},"ids":{"type":"array","items":{"type":"string"},"minItems":1,"maxItems":64}},"required":["request_id","ids"],"additionalProperties":false}}))
                }
            }
            return out;
        };
        let args = &raw["params"]["arguments"];
        let err = |s: &str| reply(raw, tool_err(s));
        if !manage::permitted(name, args, self.access) {
            return err("Access denied or confirmation missing");
        }
        let Some(key) = request_id(args) else {
            return err("HTTP writes require request_id (8-96 ASCII letters, digits, - or _)");
        };
        let mut request = raw.clone();
        let clean = &mut request["params"]["arguments"];
        clean.as_object_mut().unwrap().remove("request_id");
        if !valid_arguments(name, clean) {
            return err("Invalid tool parameters");
        }
        let Ok(digest) = crate::management::revision(&(name, &clean)) else {
            return err("Cannot verify request");
        };
        {
            let Ok(mut log) = self.receipts.lock() else {
                return err("Results unavailable");
            };
            if self.inbox.lock().map_or(true, |q| q.used.contains(key)) {
                return err("request_id unavailable or used for a proposal");
            }
            if let Some(old) = log.get(key) {
                if old.digest != digest {
                    return err("request_id already used with different arguments");
                }
                return reply(
                    raw,
                    old.result
                        .clone()
                        .unwrap_or_else(|| tool_err("Running. Check get_operation_result")),
                );
            }
            if log.len() >= LIMIT {
                return err(
                    "Session write limit reached. Check outstanding results before restarting MCP.",
                );
            }
            log.insert(
                key.into(),
                Receipt {
                    digest,
                    result: None,
                },
            );
        }
        let out = run(&request);
        let result = out
            .response
            .as_ref()
            .map(|v| v["result"].clone())
            .unwrap_or_else(|| tool_err("Check history before retrying"));
        if let Ok(mut log) = self.receipts.lock() {
            if let Some(r) = log.get_mut(key) {
                r.result = Some(if result.to_string().len() <= 65536 {
                    result
                } else {
                    tool_err("Completed with a large response. Check history before retrying.")
                })
            }
        }
        out
    }
}
