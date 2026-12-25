use frcm_core::{handle_mcp_request, FileSnapshotStore, MCP_SERVER_NAME};
use frcm_win_backend::{
    notify_shell_assoc_changed, WinRegistryStore, WinSendToStore, WinSystemEnv,
};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

/// Notification delivered to the GUI event loop whenever an external MCP agent mutates state.
#[derive(Debug, Clone)]
pub struct McpMutationNotice {
    pub action: String,
    pub requires_explorer_restart: bool,
}

/// Lightweight loopback-only (`127.0.0.1`) MCP Streamable HTTP JSON-RPC 2.0 server
/// hosted directly inside the elevated GUI process so external AI agents can call
/// context menu tools without hitting Windows UAC `ERROR_ELEVATION_REQUIRED`.
pub struct McpHttpServer {
    port: u16,
    running: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl McpHttpServer {
    pub fn start<F>(port: u16, backups_dir: PathBuf, on_mutated: F) -> Result<Self, String>
    where
        F: Fn(McpMutationNotice) + Send + Sync + 'static,
    {
        let addr = format!("127.0.0.1:{port}");
        let listener = TcpListener::bind(&addr)
            .map_err(|e| format!("无法监听 {addr}（端口可能被占用）: {e}"))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("配置监听器失败: {e}"))?;

        let running = Arc::new(AtomicBool::new(true));
        let running_bg = Arc::clone(&running);
        let notify_cb = Arc::new(on_mutated);

        let join = std::thread::spawn(move || {
            while running_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _peer)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                        handle_connection(stream, &backups_dir, &notify_cb);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(60));
                    }
                    Err(_) => {
                        std::thread::sleep(Duration::from_millis(120));
                    }
                }
            }
        });

        Ok(Self {
            port,
            running,
            join: Some(join),
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn stop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for McpHttpServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn handle_connection<F>(
    mut stream: TcpStream,
    backups_dir: &Path,
    on_mutated: &Arc<F>,
) where
    F: Fn(McpMutationNotice) + Send + Sync + 'static,
{
    let Ok((method, path, body)) = read_http_request(&mut stream) else {
        return;
    };

    if method == "OPTIONS" {
        write_http_response(&mut stream, "204 No Content", "text/plain", b"");
        return;
    }

    if path != "/mcp" && path != "/" {
        let err = json!({"error": "Not found. Use POST /mcp for MCP JSON-RPC 2.0 requests."});
        write_http_response(
            &mut stream,
            "404 Not Found",
            "application/json",
            err.to_string().as_bytes(),
        );
        return;
    }

    if method == "GET" {
        let status = json!({
            "server": MCP_SERVER_NAME,
            "transport": "streamable-http",
            "endpoint": "/mcp",
            "status": "running"
        });
        write_http_response(
            &mut stream,
            "200 OK",
            "application/json",
            status.to_string().as_bytes(),
        );
        return;
    }

    if method != "POST" {
        write_http_response(
            &mut stream,
            "405 Method Not Allowed",
            "application/json",
            br#"{"error":"Method not allowed"}"#,
        );
        return;
    }

    let payload: Value = match serde_json::from_slice(&body) {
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

    let mut reg = WinRegistryStore::new();
    let env = WinSystemEnv::new();
    let mut snaps = FileSnapshotStore::new(backups_dir.to_path_buf());
    let mut sendto = WinSendToStore::new();

    let out = handle_mcp_request(&payload, &mut reg, &env, &mut snaps, &mut sendto);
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

fn read_http_request(stream: &mut TcpStream) -> Result<(String, String, Vec<u8>), ()> {
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 2048];
    let header_end;

    loop {
        let n = stream.read(&mut chunk).map_err(|_| ())?;
        if n == 0 {
            return Err(());
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = find_subslice(&buf, b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
        if buf.len() > 64 * 1024 {
            return Err(());
        }
    }

    let header_text = String::from_utf8_lossy(&buf[..header_end]);
    let mut lines = header_text.lines();
    let req_line = lines.next().ok_or(())?;
    let mut parts = req_line.split_whitespace();
    let method = parts.next().ok_or(())?.to_string();
    let raw_path = parts.next().ok_or(())?;
    let path = raw_path.split('?').next().unwrap_or(raw_path).to_string();

    let mut content_length: usize = 0;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                content_length = v.trim().parse().unwrap_or(0);
            }
        }
    }
    if content_length > 2 * 1024 * 1024 {
        return Err(());
    }

    let mut body = buf[header_end..].to_vec();
    while body.len() < content_length {
        let n = stream.read(&mut chunk).map_err(|_| ())?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(content_length);

    Ok((method, path, body))
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn write_http_response(stream: &mut TcpStream, status: &str, content_type: &str, body: &[u8]) {
    let header = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: {content_type}; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Access-Control-Allow-Origin: http://127.0.0.1\r\n\
         Access-Control-Allow-Methods: GET, POST, OPTIONS\r\n\
         Access-Control-Allow-Headers: Content-Type, Accept, Mcp-Session-Id\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}
