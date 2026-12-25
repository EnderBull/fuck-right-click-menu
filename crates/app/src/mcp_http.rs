use frcm_core::{handle_mcp_request_with_scripts_dir, FileSnapshotStore, MCP_SERVER_NAME};
use frcm_win_backend::{
    notify_shell_assoc_changed, WinRegistryStore, WinSendToStore, WinSystemEnv,
};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MAX_CONCURRENT_CONNS: usize = 8;
const CONNECTION_DEADLINE: Duration = Duration::from_secs(5);
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;

/// Notification delivered to the GUI event loop whenever an external MCP agent mutates state.
#[derive(Debug, Clone)]
pub struct McpMutationNotice {
    pub action: String,
    pub requires_explorer_restart: bool,
}

/// Hardened loopback-only (`127.0.0.1`) MCP Streamable HTTP JSON-RPC 2.0 server
/// hosted inside the elevated GUI process.
///
/// Security controls:
/// - Strict `Host` validation (`127.0.0.1:<port>` / `localhost:<port>` / `[::1]:<port>`) to block DNS rebinding
/// - Rejects browser cross-origin requests carrying any `Origin` header (anti-CSRF)
/// - Requires `Content-Type: application/json` on `POST`
/// - Requires `Authorization: Bearer <token>` (constant-time comparison)
/// - Bounded concurrent worker threads (`MAX_CONCURRENT_CONNS`) + strict 5s total deadline per connection
/// - Non-blocking `stop()` so slow clients can never freeze the GUI thread
/// - Serializes all registry/SendTo mutations via shared `mutation_lock`
pub struct McpHttpServer {
    port: u16,
    token: String,
    running: Arc<AtomicBool>,
}

impl McpHttpServer {
    pub fn start<F>(
        port: u16,
        auth_token: String,
        backups_dir: PathBuf,
        scripts_dir: PathBuf,
        mutation_lock: Arc<Mutex<()>>,
        on_mutated: F,
    ) -> Result<Self, String>
    where
        F: Fn(McpMutationNotice) + Send + Sync + 'static,
    {
        if auth_token.trim().is_empty() {
            return Err("MCP 鉴权令牌不能为空".to_string());
        }
        let addr = format!("127.0.0.1:{port}");
        let listener = TcpListener::bind(&addr)
            .map_err(|e| format!("无法监听 {addr}（端口可能被占用）: {e}"))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("配置监听器失败: {e}"))?;

        let running = Arc::new(AtomicBool::new(true));
        let running_bg = Arc::clone(&running);
        let notify_cb = Arc::new(on_mutated);
        let active_conns = Arc::new(AtomicUsize::new(0));
        let token_arc = Arc::new(auth_token.clone());

        std::thread::spawn(move || {
            while running_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _peer)) => {
                        let prev = active_conns.fetch_add(1, Ordering::AcqRel);
                        if prev >= MAX_CONCURRENT_CONNS {
                            active_conns.fetch_sub(1, Ordering::AcqRel);
                            let mut s = stream;
                            let _ = s.set_write_timeout(Some(Duration::from_millis(500)));
                            write_http_response(
                                &mut s,
                                "503 Service Unavailable",
                                "application/json",
                                br#"{"error":"Too many concurrent MCP connections"}"#,
                            );
                            continue;
                        }
                        let active_ref = Arc::clone(&active_conns);
                        let bdir = backups_dir.clone();
                        let sdir = scripts_dir.clone();
                        let tok = Arc::clone(&token_arc);
                        let mlock = Arc::clone(&mutation_lock);
                        let cb = Arc::clone(&notify_cb);
                        std::thread::spawn(move || {
                            struct ConnGuard(Arc<AtomicUsize>);
                            impl Drop for ConnGuard {
                                fn drop(&mut self) {
                                    self.0.fetch_sub(1, Ordering::AcqRel);
                                }
                            }
                            let _guard = ConnGuard(active_ref);
                            let _ = stream.set_nonblocking(false);
                            handle_connection(stream, port, &tok, &bdir, &sdir, &mlock, &cb);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    Err(_) => {
                        std::thread::sleep(Duration::from_millis(120));
                    }
                }
            }
        });

        Ok(Self {
            port,
            token: auth_token,
            running,
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    /// Signals the listener loop to exit immediately without blocking the UI thread.
    pub fn stop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
    }
}

impl Drop for McpHttpServer {
    fn drop(&mut self) {
        self.stop();
    }
}

struct ParsedRequest {
    method: String,
    path: String,
    host: Option<String>,
    origin: Option<String>,
    content_type: Option<String>,
    authorization: Option<String>,
    body: Vec<u8>,
}

fn handle_connection<F>(
    mut stream: TcpStream,
    port: u16,
    expected_token: &str,
    backups_dir: &Path,
    scripts_dir: &Path,
    mutation_lock: &Arc<Mutex<()>>,
    on_mutated: &Arc<F>,
) where
    F: Fn(McpMutationNotice) + Send + Sync + 'static,
{
    let deadline = Instant::now() + CONNECTION_DEADLINE;
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));

    let req = match read_http_request(&mut stream, deadline) {
        Ok(r) => r,
        Err(ReadErr::TooLarge) => {
            write_http_response(
                &mut stream,
                "413 Payload Too Large",
                "application/json",
                br#"{"error":"Request too large"}"#,
            );
            return;
        }
        Err(ReadErr::Timeout) => {
            write_http_response(
                &mut stream,
                "408 Request Timeout",
                "application/json",
                br#"{"error":"Request timed out"}"#,
            );
            return;
        }
        Err(ReadErr::Malformed) => return,
    };

    // 1. Anti-DNS-Rebinding: strictly require loopback Host header matching bound port
    if !is_allowed_loopback_host(req.host.as_deref(), port) {
        write_http_response(
            &mut stream,
            "403 Forbidden",
            "application/json",
            br#"{"error":"Forbidden Host header (loopback only)"}"#,
        );
        return;
    }

    // 2. Anti-CSRF: reject any browser cross-origin request carrying an Origin header
    if req.origin.is_some() {
        write_http_response(
            &mut stream,
            "403 Forbidden",
            "application/json",
            br#"{"error":"Browser Origin requests are not permitted"}"#,
        );
        return;
    }

    // 3. Bearer token authentication (constant-time comparison)
    if !is_valid_bearer_auth(req.authorization.as_deref(), expected_token) {
        write_http_response(
            &mut stream,
            "401 Unauthorized",
            "application/json",
            br#"{"error":"Missing or invalid Authorization: Bearer token"}"#,
        );
        return;
    }

    if req.path != "/mcp" && req.path != "/" {
        let err = json!({"error": "Not found. Use POST /mcp for MCP JSON-RPC 2.0 requests."});
        write_http_response(
            &mut stream,
            "404 Not Found",
            "application/json",
            err.to_string().as_bytes(),
        );
        return;
    }

    if req.method == "GET" {
        let status = json!({
            "server": MCP_SERVER_NAME,
            "transport": "streamable-http",
            "endpoint": "/mcp",
            "status": "running",
            "auth": "bearer"
        });
        write_http_response(
            &mut stream,
            "200 OK",
            "application/json",
            status.to_string().as_bytes(),
        );
        return;
    }

    if req.method != "POST" {
        write_http_response(
            &mut stream,
            "405 Method Not Allowed",
            "application/json",
            br#"{"error":"Method not allowed"}"#,
        );
        return;
    }

    // 4. Require JSON Content-Type (extra defense against simple non-JSON requests)
    let is_json = req
        .content_type
        .as_deref()
        .is_some_and(|ct| ct.to_ascii_lowercase().starts_with("application/json"));
    if !is_json {
        write_http_response(
            &mut stream,
            "415 Unsupported Media Type",
            "application/json",
            br#"{"error":"Content-Type must be application/json"}"#,
        );
        return;
    }

    let payload: Value = match serde_json::from_slice(&req.body) {
        Ok(v) => v,
        Err(e) => {
            let err = json!({
                "jsonrpc": "2.0",
                "id": null,
                "error": { "code": -32700, "message": format!("Parse error: {e}") }
            });
            write_http_response(
                &mut stream,
                "400 Bad Request",
                "application/json",
                err.to_string().as_bytes(),
            );
            return;
        }
    };

    let out = {
        let _guard = mutation_lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut reg = WinRegistryStore::new();
        let env = WinSystemEnv::new();
        let mut snaps = FileSnapshotStore::new(backups_dir.to_path_buf());
        let mut sendto = WinSendToStore::new();
        handle_mcp_request_with_scripts_dir(
            &payload,
            &mut reg,
            &env,
            &mut snaps,
            &mut sendto,
            Some(scripts_dir),
        )
    };

    if let Some(action) = out.mutated_action {
        notify_shell_assoc_changed();
        on_mutated(McpMutationNotice {
            action,
            requires_explorer_restart: out.requires_explorer_restart,
        });
    }

    match out.response {
        Some(resp) => {
            let bytes = serde_json::to_vec(&resp).unwrap_or_default();
            write_http_response(&mut stream, "200 OK", "application/json", &bytes);
        }
        None => {
            write_http_response(&mut stream, "202 Accepted", "application/json", b"");
        }
    }
}

enum ReadErr {
    Timeout,
    TooLarge,
    Malformed,
}

fn read_http_request(stream: &mut TcpStream, deadline: Instant) -> Result<ParsedRequest, ReadErr> {
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 2048];
    let header_end;

    loop {
        let rem = deadline
            .checked_duration_since(Instant::now())
            .ok_or(ReadErr::Timeout)?;
        if rem.is_zero() {
            return Err(ReadErr::Timeout);
        }
        let _ = stream.set_read_timeout(Some(rem));
        let n = match stream.read(&mut chunk) {
            Ok(0) => return Err(ReadErr::Malformed),
            Ok(n) => n,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) =>
            {
                return Err(ReadErr::Timeout);
            }
            Err(_) => return Err(ReadErr::Malformed),
        };
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = find_subslice(&buf, b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
        if buf.len() > MAX_HEADER_BYTES {
            return Err(ReadErr::TooLarge);
        }
    }

    let header_text = String::from_utf8_lossy(&buf[..header_end]);
    let mut lines = header_text.lines();
    let req_line = lines.next().ok_or(ReadErr::Malformed)?;
    let mut parts = req_line.split_whitespace();
    let method = parts.next().ok_or(ReadErr::Malformed)?.to_string();
    let raw_path = parts.next().ok_or(ReadErr::Malformed)?;
    let path = raw_path.split('?').next().unwrap_or(raw_path).to_string();

    let mut content_length: usize = 0;
    let mut host = None;
    let mut origin = None;
    let mut content_type = None;
    let mut authorization = None;

    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            if key.eq_ignore_ascii_case("content-length") {
                content_length = val.parse().map_err(|_| ReadErr::Malformed)?;
            } else if key.eq_ignore_ascii_case("host") {
                host = Some(val.to_string());
            } else if key.eq_ignore_ascii_case("origin") {
                origin = Some(val.to_string());
            } else if key.eq_ignore_ascii_case("content-type") {
                content_type = Some(val.to_string());
            } else if key.eq_ignore_ascii_case("authorization") {
                authorization = Some(val.to_string());
            }
        }
    }
    if content_length > MAX_BODY_BYTES {
        return Err(ReadErr::TooLarge);
    }

    let mut body = buf[header_end..].to_vec();
    while body.len() < content_length {
        let rem = deadline
            .checked_duration_since(Instant::now())
            .ok_or(ReadErr::Timeout)?;
        if rem.is_zero() {
            return Err(ReadErr::Timeout);
        }
        let _ = stream.set_read_timeout(Some(rem));
        let n = match stream.read(&mut chunk) {
            Ok(0) => return Err(ReadErr::Malformed),
            Ok(n) => n,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) =>
            {
                return Err(ReadErr::Timeout);
            }
            Err(_) => return Err(ReadErr::Malformed),
        };
        body.extend_from_slice(&chunk[..n]);
        if body.len() > MAX_BODY_BYTES {
            return Err(ReadErr::TooLarge);
        }
    }
    body.truncate(content_length);

    Ok(ParsedRequest {
        method,
        path,
        host,
        origin,
        content_type,
        authorization,
        body,
    })
}

fn is_allowed_loopback_host(host: Option<&str>, port: u16) -> bool {
    let Some(h) = host else {
        return false;
    };
    let lower = h.trim().to_ascii_lowercase();
    lower == format!("127.0.0.1:{port}")
        || lower == format!("localhost:{port}")
        || lower == format!("[::1]:{port}")
}

fn is_valid_bearer_auth(auth_header: Option<&str>, expected_token: &str) -> bool {
    let Some(header) = auth_header else {
        return false;
    };
    let Some((scheme, supplied)) = header.trim().split_once(' ') else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("bearer") {
        return false;
    }
    constant_time_eq(supplied.trim().as_bytes(), expected_token.as_bytes())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn write_http_response(stream: &mut TcpStream, status: &str, content_type: &str, body: &[u8]) {
    let header = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: {content_type}; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}
