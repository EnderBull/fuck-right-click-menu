//! One lifetime per authenticated HTTP listener and token. Never persist arguments.
use super::*;
use std::{collections::BTreeMap, sync::Mutex};
const QUERY: &str = "get_operation_result";
const LIMIT: usize = 512;
struct Receipt {
    digest: String,
    result: Option<Value>,
}

pub struct HttpSession {
    access: Access,
    tickets: Tickets,
    receipts: Mutex<BTreeMap<String, Receipt>>,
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
        }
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
