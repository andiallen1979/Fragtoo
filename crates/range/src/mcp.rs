// SPDX-License-Identifier: GPL-2.0-or-later
//! Stateless Streamable HTTP MCP endpoint for persistent range chroots.
//! Implements protocol 2026-07-28 and binds only to loopback. TLS termination
//! and remote routing are deliberately delegated to the authenticated tunnel.

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use serde_json::{json, Value};

const VERSION: &str = "2026-07-28";
const ENDPOINT: &str = "/mcp";
const MAX_HEADERS: usize = 16 * 1024;
const MAX_BODY: usize = 4 * 1024 * 1024;
const MAX_CLIENTS: usize = 32;
const SERVER_NAME: &str = "fragtoo-range";
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

type Result<T> = std::result::Result<T, String>;

#[derive(Clone)]
struct Config {
    base: PathBuf,
    token: Vec<u8>,
    origins: HashSet<String>,
}

struct Request {
    method: String,
    target: String,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

struct HttpError {
    status: u16,
    message: String,
}

#[derive(Debug)]
struct RpcError {
    code: i64,
    message: String,
    data: Option<Value>,
}

fn rpc_error(code: i64, message: impl Into<String>) -> RpcError {
    RpcError { code, message: message.into(), data: None }
}

fn rpc_error_data(code: i64, message: impl Into<String>, data: Value) -> RpcError {
    RpcError { code, message: message.into(), data: Some(data) }
}

fn jsonrpc_error(id: Value, error: RpcError) -> Value {
    let mut body = json!({"jsonrpc":"2.0","id":id,"error":{"code":error.code,"message":error.message}});
    if let Some(data) = error.data {
        body["error"]["data"] = data;
    }
    body
}

pub fn serve(base: &Path, listen: &str, token_file: &Path, allowed_origins: &[String]) -> Result<()> {
    if unsafe { libc::geteuid() } != 0 {
        return Err("range mcp must run as root; it exposes privileged chroot operations".into());
    }
    let address: SocketAddr = listen.parse().map_err(|e| format!("invalid listen address {listen:?}: {e}"))?;
    if !address.ip().is_loopback() {
        return Err(format!("range MCP binds to loopback only, not {}", address.ip()));
    }
    validate_origins(allowed_origins)?;
    let token = load_token(token_file)?;
    let config = Arc::new(Config {
        base: base.to_path_buf(),
        token,
        origins: allowed_origins.iter().cloned().collect(),
    });
    let listener = TcpListener::bind(address).map_err(|e| format!("bind {address}: {e}"))?;
    eprintln!("range MCP listening on http://{address}{ENDPOINT}");
    eprintln!("protocol {VERSION}; POST-only; bearer authentication enabled");
    eprintln!("Origin policy: {}", if config.origins.is_empty() {
        "requests without Origin only".to_string()
    } else {
        config.origins.iter().cloned().collect::<Vec<_>>().join(", ")
    });

    let active = Arc::new(AtomicUsize::new(0));
    for incoming in listener.incoming() {
        match incoming {
            Ok(stream) => {
                if active.fetch_add(1, Ordering::AcqRel) >= MAX_CLIENTS {
                    active.fetch_sub(1, Ordering::AcqRel);
                    drop(stream);
                    continue;
                }
                let config = Arc::clone(&config);
                let active = Arc::clone(&active);
                let _ = thread::Builder::new().name("range-mcp".into()).spawn(move || {
                    let _ = handle(stream, &config);
                    active.fetch_sub(1, Ordering::AcqRel);
                });
            }
            Err(error) => eprintln!("range MCP accept: {error}"),
        }
    }
    Ok(())
}

fn validate_origins(origins: &[String]) -> Result<()> {
    let mut seen = HashSet::new();
    for origin in origins {
        if !seen.insert(origin) {
            return Err(format!("duplicate allowed Origin {origin:?}"));
        }
        let (scheme, authority) = origin.split_once("://")
            .ok_or_else(|| format!("allowed Origin {origin:?} must include a scheme"))?;
        if !matches!(scheme, "http" | "https")
            || authority.is_empty()
            || authority.contains('/')
            || authority.contains('?')
            || authority.contains('#')
            || authority.contains('@')
            || authority.bytes().any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
        {
            return Err(format!("allowed Origin {origin:?} is not an origin-only URL"));
        }
    }
    Ok(())
}

fn load_token(path: &Path) -> Result<Vec<u8>> {
    let meta = fs::symlink_metadata(path).map_err(|e| format!("inspect token file {}: {e}", path.display()))?;
    if !meta.file_type().is_file() {
        return Err("token path must be a regular file, not a symlink".into());
    }
    if meta.uid() != unsafe { libc::geteuid() } {
        return Err("token file must be owned by the range MCP service user".into());
    }
    if meta.mode() & 0o077 != 0 {
        return Err("token file must be mode 0600 or stricter".into());
    }
    let mut options = OpenOptions::new();
    options.read(true).custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW);
    let mut text = String::new();
    options.open(path).map_err(|e| format!("open token file: {e}"))?
        .read_to_string(&mut text).map_err(|e| format!("read token file: {e}"))?;
    let token = text.trim_end_matches(['\r', '\n']);
    if token.len() < 32 || token.len() > 4096 || !token.is_ascii()
        || token.bytes().any(|b| b <= 0x20 || b >= 0x7f)
    {
        return Err("token must contain 32–4096 visible ASCII bytes with no whitespace".into());
    }
    Ok(token.as_bytes().to_vec())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() { return false; }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) { diff |= x ^ y; }
    diff == 0
}

fn read_request<R: Read>(stream: &mut R) -> std::result::Result<Request, HttpError> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).map_err(|e| HttpError { status: 400, message: e.to_string() })?;
    if line.len() > 8192 || !line.is_ascii() {
        return Err(HttpError { status: 400, message: "invalid request line".into() });
    }
    let parts: Vec<&str> = line.trim_end_matches(['\r','\n']).split_ascii_whitespace().collect();
    if parts.len() != 3 || parts[2] != "HTTP/1.1" {
        return Err(HttpError { status: 400, message: "expected HTTP/1.1 request line".into() });
    }
    let method = parts[0].to_string();
    let target = parts[1].to_string();
    let mut headers = BTreeMap::new();

    let mut total = line.len();
    loop {
        line.clear();
        let n = reader.read_line(&mut line).map_err(|e| HttpError { status: 400, message: e.to_string() })?;
        if n == 0 { return Err(HttpError { status: 400, message: "connection closed in headers".into() }); }
        total += n;
        if total > MAX_HEADERS { return Err(HttpError { status: 431, message: "headers exceed 16 KiB".into() }); }
        if line == "\r\n" || line == "\n" { break; }
        if !line.is_ascii() { return Err(HttpError { status: 400, message: "HTTP headers must be ASCII".into() }); }
        let raw = line.trim_end_matches(['\r','\n']);
        if raw.starts_with(' ') || raw.starts_with('\t') {
            return Err(HttpError { status: 400, message: "folded headers are not accepted".into() });
        }
        let (name, value) = raw.split_once(':').ok_or_else(|| HttpError { status: 400, message: "malformed header".into() })?;
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_|~".contains(&b) || b == 0x60) {
            return Err(HttpError { status: 400, message: "invalid header name".into() });
        }
        let value = value.trim();
        if value.bytes().any(|b| (b < 0x20 && b != b'\t') || b == 0x7f) {
            return Err(HttpError { status: 400, message: "invalid header value".into() });
        }
        let key = name.to_ascii_lowercase();
        if headers.insert(key.clone(), value.to_string()).is_some() {
            return Err(HttpError { status: 400, message: format!("duplicate header {key}") });
        }
    }
    if !headers.contains_key("host") {
        return Err(HttpError { status: 400, message: "Host header required".into() });
    }
    if headers.contains_key("transfer-encoding") {
        return Err(HttpError { status: 400, message: "Transfer-Encoding is not supported".into() });
    }
    if headers.contains_key("expect") {
        return Err(HttpError { status: 417, message: "Expect/100-continue is not supported".into() });
    }
    let length = headers.get("content-length").ok_or_else(|| HttpError { status: 411, message: "Content-Length required".into() })?
        .parse::<usize>().map_err(|_| HttpError { status: 400, message: "invalid Content-Length".into() })?;
    if length > MAX_BODY { return Err(HttpError { status: 413, message: "body exceeds 4 MiB".into() }); }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).map_err(|e| HttpError { status: 400, message: e.to_string() })?;
    Ok(Request { method, target, headers, body })
}

fn header<'a>(request: &'a Request, key: &str) -> Option<&'a str> {
    request.headers.get(key).map(String::as_str)
}

fn accept_ok(value: &str) -> bool {
    let mut has_json = false;
    let mut has_sse = false;
    for item in value.split(',') {
        match item.trim().split(';').next().unwrap_or("").trim() {
            "application/json" => has_json = true,
            "text/event-stream" => has_sse = true,
            _ => {}
        }
    }
    has_json && has_sse
}

fn respond(stream: &mut TcpStream, status: u16, body: Option<&Value>) -> io::Result<()> {
    let bytes = body.map(|v| serde_json::to_vec(v).unwrap_or_default()).unwrap_or_default();
    let content_type = if body.is_some() { "application/json" } else { "text/plain; charset=utf-8" };
    write!(stream,
        "HTTP/1.1 {status} {}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
        match status { 200=>"OK",400=>"Bad Request",401=>"Unauthorized",403=>"Forbidden",404=>"Not Found",405=>"Method Not Allowed",411=>"Length Required",413=>"Content Too Large",417=>"Expectation Failed",431=>"Request Header Fields Too Large",_=>"Error" },
        bytes.len()
    )?;
    stream.write_all(&bytes)?;
    stream.flush()
}

fn handle(mut stream: TcpStream, config: &Config) -> io::Result<()> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(60)));
    let request = match read_request(&mut stream) {
        Ok(request) => request,
        Err(error) => { eprintln!("range MCP HTTP parse error: {}", error.message); let _ = respond(&mut stream, error.status, None); return Ok(()); }
    };
    if request.method != "POST" {
        let _ = respond(&mut stream, 405, None); return Ok(());
    }
    if request.target != ENDPOINT {
        let _ = respond(&mut stream, 404, None); return Ok(());
    }
    if let Some(origin) = header(&request, "origin") {
        if !config.origins.contains(origin) {
            let _ = respond(&mut stream, 403, None); return Ok(());
        }
    }
    let authorization = header(&request, "authorization").unwrap_or("");
    let supplied = authorization.strip_prefix("Bearer ").unwrap_or("").as_bytes();
    if !constant_time_eq(supplied, &config.token) {
        let _ = respond(&mut stream, 401, None); return Ok(());
    }
    if !header(&request, "accept").is_some_and(accept_ok)
        || !header(&request, "content-type").is_some_and(|v| v.to_ascii_lowercase().starts_with("application/json"))
    {
        let _ = respond(&mut stream, 400, None); return Ok(());
    }
    let value: Value = match serde_json::from_slice(&request.body) {
        Ok(value) => value,
        Err(error) => {
            let body = jsonrpc_error(Value::Null, rpc_error(-32700, format!("Parse error: {error}")));
            let _ = respond(&mut stream, 400, Some(&body)); return Ok(());
        }
    };
    let id = value.get("id").cloned().unwrap_or(Value::Null);
    let response = match dispatch(&request, &value, &config.base) {
        Ok(result) => json!({"jsonrpc":"2.0","id":id,"result":result}),
        Err(error) => jsonrpc_error(id, error),
    };
    let status = match response.pointer("/error/code").and_then(Value::as_i64) {
        Some(-32601) => 404,
        Some(-32020) | Some(-32021) | Some(-32022) | Some(-32700) | Some(-32600) | Some(-32602) => 400,
        _ => 200,
    };
    respond(&mut stream, status, Some(&response))
}

fn dispatch(request: &Request, value: &Value, base: &Path) -> std::result::Result<Value, RpcError> {
    if value.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Err(rpc_error(-32600, "jsonrpc must be 2.0"));
    }
    if !matches!(value.get("id"), Some(Value::String(_) | Value::Number(_))) {
        return Err(rpc_error(-32600, "request id must be a string or number"));
    }
    let method = value.get("method").and_then(Value::as_str)
        .ok_or_else(|| rpc_error(-32600, "method must be a string"))?;
    let params = value.get("params").and_then(Value::as_object)
        .ok_or_else(|| rpc_error(-32600, "params object is required"))?;
    if header(request, "mcp-method") != Some(method) {
        return Err(rpc_error(-32020, "Mcp-Method header does not match the JSON-RPC method"));
    }
    let meta = params.get("_meta").and_then(Value::as_object)
        .ok_or_else(|| rpc_error(-32600, "params._meta is required"))?;
    let version = meta.get("io.modelcontextprotocol/protocolVersion").and_then(Value::as_str)
        .ok_or_else(|| rpc_error(-32600, "protocolVersion is required in request _meta"))?;
    if !meta.get("io.modelcontextprotocol/clientCapabilities").is_some_and(Value::is_object) {
        return Err(rpc_error(-32600, "clientCapabilities object is required in request _meta"));
    }
    let header_version = header(request, "mcp-protocol-version")
        .ok_or_else(|| rpc_error(-32020, "MCP-Protocol-Version header is required"))?;
    if header_version != version {
        return Err(rpc_error(-32020, "MCP-Protocol-Version header does not match request _meta"));
    }
    if version != VERSION {
        return Err(rpc_error_data(-32022, "Unsupported protocol version", json!({"supported":[VERSION],"requested":version})));
    }

    match method {
        "server/discover" => {
            if header(request, "mcp-name").is_some() {
                return Err(rpc_error(-32020, "Mcp-Name is not used for server/discover"));
            }
            Ok(json!({
                "resultType":"complete",
                "supportedVersions":[VERSION],
                "capabilities":{"tools":{"listChanged":false}},
                "_meta":{"io.modelcontextprotocol/serverInfo":{"name":SERVER_NAME,"version":SERVER_VERSION}},
                "instructions":"Persistent Fragtoo stage3 and clean test chroot manager. range_exec runs commands as root inside a chroot; this is a trusted development environment, not a security boundary against hostile code.",
                "ttlMs":30000,
                "cacheScope":"private"
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => {
            if header(request, "mcp-name").is_some() {
                return Err(rpc_error(-32020, "Mcp-Name is not used for tools/list"));
            }
            if params.get("cursor").is_some_and(|v| !v.is_null()) {
                return Err(rpc_error(-32602, "tools/list pagination is not implemented; omit cursor"));
            }
            Ok(json!({"resultType":"complete","tools":tools(),"ttlMs":0,"cacheScope":"private"}))
        }
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str)
                .ok_or_else(|| rpc_error(-32602, "tools/call requires params.name"))?;
            if header(request, "mcp-name") != Some(name) {
                return Err(rpc_error(-32020, "Mcp-Name header does not match params.name"));
            }
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            if !args.is_object() {
                return Err(rpc_error(-32602, "tools/call arguments must be an object"));
            }
            let (text, structured, failed) = execute_tool(base, name, &args);
            Ok(json!({
                "resultType":"complete",
                "content":[{"type":"text","text":text}],
                "structuredContent":structured,
                "isError":failed,
                "_meta":{"io.modelcontextprotocol/serverInfo":{"name":SERVER_NAME,"version":SERVER_VERSION}}
            }))
        }
        _ => Err(rpc_error(-32601, format!("Method not found: {method}"))),
    }
}

fn tools() -> Vec<Value> {
    vec![
        json!({"name":"range_list","title":"List ranges","description":"List configured ranges and root presence. Read-only.","inputSchema":{"type":"object","properties":{},"additionalProperties":false},"annotations":{"readOnlyHint":true,"openWorldHint":false}}),
        json!({"name":"range_init","title":"Initialize a stage3 range","description":"Privileged: initialize a new persistent range from an already authenticated local stage3 archive. SRC, DISTFILES and PKGDIR must exist. Does not download or authenticate stage3.","inputSchema":{"type":"object","additionalProperties":false,"properties":{"name":{"type":"string"},"stage3":{"type":"string","description":"Absolute path to authenticated local stage3 archive."},"src":{"type":"string"},"distfiles":{"type":"string"},"pkgdir":{"type":"string"},"platform":{"type":"string"}},"required":["name","stage3","src","distfiles","pkgdir"]},"annotations":{"destructiveHint":true,"openWorldHint":false}}),
        json!({"name":"range_exec","title":"Execute in a range","description":"Privileged argv execution as root inside a chroot and private mount namespace. Trusted development operations only; chroot is not a security boundary against hostile code. No implicit shell. Output capped at 1 MiB per stream.","inputSchema":{"type":"object","additionalProperties":false,"properties":{"name":{"type":"string"},"argv":{"type":"array","items":{"type":"string"},"minItems":1},"cwd":{"type":"string","description":"Absolute guest working directory."},"timeout_s":{"type":"integer","minimum":1,"maximum":86400}},"required":["name","argv"]},"annotations":{"destructiveHint":true,"openWorldHint":false}}),
        json!({"name":"range_destroy","title":"Destroy range root","description":"Destructive: remove only <base>/<name>/root; preserve range.conf and host SRC/cache/output directories.","inputSchema":{"type":"object","additionalProperties":false,"properties":{"name":{"type":"string"}},"required":["name"]},"annotations":{"destructiveHint":true,"openWorldHint":false}}),
        json!({"name":"range_read","title":"Read source file","description":"Read UTF-8 text from the configured host SRC tree. Relative paths only, no symlinks, 4 MiB maximum.","inputSchema":{"type":"object","additionalProperties":false,"properties":{"name":{"type":"string"},"path":{"type":"string"}},"required":["name","path"]},"annotations":{"readOnlyHint":true,"openWorldHint":false}}),
        json!({"name":"range_write","title":"Write source file","description":"Atomically write UTF-8 text below the host SRC tree. Parent dirs must exist; relative paths only; symlinks refused; 4 MiB maximum.","inputSchema":{"type":"object","additionalProperties":false,"properties":{"name":{"type":"string"},"path":{"type":"string"},"content":{"type":"string"}},"required":["name","path","content"]},"annotations":{"destructiveHint":true,"openWorldHint":false}}),
        json!({"name":"range_edit","title":"Edit source file","description":"Replace text below the host SRC tree. By default the match must be unique; replace_all permits multiple occurrences.","inputSchema":{"type":"object","additionalProperties":false,"properties":{"name":{"type":"string"},"path":{"type":"string"},"find":{"type":"string"},"replace":{"type":"string"},"replace_all":{"type":"boolean"}},"required":["name","path","find","replace"]},"annotations":{"destructiveHint":true,"openWorldHint":false}}),
        json!({"name":"range_ls","title":"List source directory","description":"List entries below a relative directory in the configured SRC tree. Symlinks are listed, never followed.","inputSchema":{"type":"object","additionalProperties":false,"properties":{"name":{"type":"string"},"path":{"type":"string"}},"required":["name"]},"annotations":{"readOnlyHint":true,"openWorldHint":false}})
    ]
}

fn required<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
        .ok_or_else(|| format!("{key} must be a non-empty string"))
}

fn optional<'a>(args: &'a Value, key: &str) -> Result<Option<&'a str>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        _ => Err(format!("{key} must be a string")),
    }
}

fn source_root(base: &Path, name: &str) -> Result<PathBuf> {
    crate::list(base).map_err(|e| e.to_string())?.into_iter()
        .find(|entry| entry.name == name)
        .map(|entry| entry.config.src)
        .ok_or_else(|| format!("range {name:?} is not configured"))
}

fn execute_tool(base: &Path, name: &str, args: &Value) -> (String, Value, bool) {
    let result: Result<(String, Value)> = (|| match name {
        "range_list" => {
            let ranges = crate::list(base).map_err(|e| e.to_string())?;
            let data: Vec<Value> = ranges.into_iter().map(|r| json!({
                "name":r.name,"root_exists":r.root_exists,"src":r.config.src,
                "distfiles":r.config.distfiles,"pkgdir":r.config.pkgdir,
                "platform":r.config.platform,"stage3":r.config.stage3
            })).collect();
            Ok((format!("{} configured range(s)", data.len()), json!({"ranges":data})))
        }
        "range_init" => {
            let name = required(args, "name")?;
            let stage3 = Path::new(required(args, "stage3")?);
            let src = Path::new(required(args, "src")?);
            let distfiles = Path::new(required(args, "distfiles")?);
            let pkgdir = Path::new(required(args, "pkgdir")?);
            let platform = optional(args, "platform")?;
            let root = crate::init(base, name, stage3, src, distfiles, pkgdir, platform).map_err(|e| e.to_string())?;
            Ok((format!("initialized range {name} at {}", root.display()), json!({"name":name,"root":root,"config":root.parent().unwrap().join("range.conf")})))
        }
        "range_exec" => {
            let name = required(args, "name")?;
            let argv = args.get("argv").and_then(Value::as_array).filter(|a| !a.is_empty())
                .ok_or("argv must be a non-empty array of strings")?;
            let mut command = Vec::new();
            for value in argv {
                let item = value.as_str().filter(|s| !s.is_empty()).ok_or("each argv item must be a non-empty string")?;
                command.push(item.to_string());
            }
            let cwd = optional(args, "cwd")?;
            let timeout = match args.get("timeout_s") {
                None | Some(Value::Null) => None,
                Some(v) => Some(Duration::from_secs(v.as_u64().filter(|s| (1..=86400).contains(s)).ok_or("timeout_s must be 1–86400")?))
            };
            let result = crate::exec(base, name, &command, cwd, timeout).map_err(|e| e.to_string())?;
            let text = format!("exit={:?} timed_out={} duration={}ms\n--- stdout ---\n{}{}--- stderr ---\n{}{}",
                result.exit_code,result.timed_out,result.duration_ms,result.stdout,
                if result.stdout_truncated {"\n[stdout truncated at 1 MiB]\n"} else {""},
                result.stderr,if result.stderr_truncated {"\n[stderr truncated at 1 MiB]\n"} else {""});
            Ok((text, json!({"name":name,"argv":command,"exit_code":result.exit_code,"timed_out":result.timed_out,
                "stdout":result.stdout,"stderr":result.stderr,"stdout_truncated":result.stdout_truncated,
                "stderr_truncated":result.stderr_truncated,"duration_ms":result.duration_ms})))
        }
        "range_destroy" => {
            let name = required(args, "name")?;
            let removed = crate::destroy(base, name).map_err(|e| e.to_string())?;
            Ok((if removed {format!("destroyed root for {name}; config and host directories remain")} else {format!("range {name} has no root")},
                json!({"name":name,"root_removed":removed,"config_preserved":true,"host_directories_preserved":true})))
        }
        "range_read" => {
            let name = required(args, "name")?;
            let path = required(args, "path")?;
            let src = source_root(base, name)?;
            let content = super::srcfs::read(&src, path).map_err(|e| e.to_string())?;
            Ok((content.clone(), json!({"name":name,"path":path,"content":content})))
        }
        "range_write" => {
            let name = required(args, "name")?;
            let path = required(args, "path")?;
            let content = args.get("content").and_then(Value::as_str).ok_or("content must be a string")?;
            let src = source_root(base, name)?;
            super::srcfs::write(&src, path, content).map_err(|e| e.to_string())?;
            Ok((format!("wrote {} bytes to {path}", content.len()), json!({"name":name,"path":path,"bytes":content.len()})))
        }
        "range_edit" => {
            let name = required(args, "name")?;
            let path = required(args, "path")?;
            let find = args.get("find").and_then(Value::as_str).ok_or("find must be a string")?;
            let replace = args.get("replace").and_then(Value::as_str).ok_or("replace must be a string")?;
            let replace_all = args.get("replace_all").and_then(Value::as_bool).unwrap_or(false);
            let src = source_root(base, name)?;
            let count = super::srcfs::edit(&src, path, find, replace, replace_all).map_err(|e| e.to_string())?;
            Ok((format!("replaced {count} occurrence(s) in {path}"), json!({"name":name,"path":path,"replacements":count})))
        }
        "range_ls" => {
            let name = required(args, "name")?;
            let path = optional(args, "path")?.unwrap_or(".");
            let src = source_root(base, name)?;
            let entries = super::srcfs::list(&src, path).map_err(|e| e.to_string())?;
            let data: Vec<Value> = entries.into_iter().map(|e| json!({"name":e.name,"type":e.kind,"size":e.size})).collect();
            Ok((format!("{} entr(y/ies) in {path}", data.len()), json!({"name":name,"path":path,"entries":data})))
        }
        _ => Err(format!("unknown range tool {name:?}")),
    })();
    match result {
        Ok((text, structured)) => (text, structured, false),
        Err(error) => (error.clone(), json!({"error":error}), true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(method: &str, name: Option<&str>, version: &str) -> Request {
        let mut headers = BTreeMap::new();
        headers.insert("mcp-method".into(), method.into());
        headers.insert("mcp-protocol-version".into(), version.into());
        if let Some(name) = name { headers.insert("mcp-name".into(), name.into()); }
        Request { method:"POST".into(),target:ENDPOINT.into(),headers,body:Vec::new() }
    }

    fn body(method: &str, name: Option<&str>, version: &str) -> Value {
        let mut params = json!({"_meta":{
            "io.modelcontextprotocol/protocolVersion":version,
            "io.modelcontextprotocol/clientCapabilities":{}
        }});
        if let Some(name) = name {
            params["name"] = json!(name);
            params["arguments"] = json!({});
        }
        json!({"jsonrpc":"2.0","id":1,"method":method,"params":params})
    }

    #[test]
    fn accepts_only_loopback_listen_addresses_and_valid_origins() {
        assert!("127.0.0.1:8787".parse::<SocketAddr>().unwrap().ip().is_loopback());
        assert!(!"0.0.0.0:8787".parse::<SocketAddr>().unwrap().ip().is_loopback());
        validate_origins(&["https://chatgpt.com".into(),"http://localhost:3000".into()]).unwrap();
        assert!(validate_origins(&["https://example.com/path".into()]).is_err());
        assert!(validate_origins(&["file:///tmp".into()]).is_err());
    }

    #[test]
    fn bearer_token_comparison_rejects_different_values() {
        assert!(constant_time_eq(b"0123456789abcdef0123456789abcdef",b"0123456789abcdef0123456789abcdef"));
        assert!(!constant_time_eq(b"0123456789abcdef0123456789abcdef",b"0123456789abcdef0123456789abcdeg"));
        assert!(!constant_time_eq(b"short",b"0123456789abcdef0123456789abcdef"));
    }

    #[test]
    fn accept_header_requires_both_mcp_media_types() {
        assert!(accept_ok("application/json, text/event-stream"));
        assert!(accept_ok("text/event-stream;q=0.7, application/json"));
        assert!(!accept_ok("application/json"));
        assert!(!accept_ok("*/*"));
    }

    #[test]
    fn advertised_tools_are_deterministic_and_include_source_operations() {
        let definitions = tools();
        let names: Vec<&str> = definitions.iter().filter_map(|v| v["name"].as_str()).collect();
        assert_eq!(names,["range_list","range_init","range_exec","range_destroy","range_read","range_write","range_edit","range_ls"]);
    }

    #[test]
    fn modern_headers_and_metadata_must_match() {
        let request = req("tools/call",Some("range_list"),VERSION);
        assert!(dispatch(&request,&body("tools/call",Some("range_list"),VERSION),Path::new("/tmp")).is_ok());
        let mut bad = request;
        bad.headers.insert("mcp-name".into(),"not-range-list".into());
        assert_eq!(dispatch(&bad,&body("tools/call",Some("range_list"),VERSION),Path::new("/tmp")).unwrap_err().code,-32020);
    }

    #[test]
    fn unsupported_protocol_version_advertises_supported_versions() {
        let request = req("tools/list",None,"1900-01-01");
        let error = dispatch(&request,&body("tools/list",None,"1900-01-01"),Path::new("/tmp")).unwrap_err();
        assert_eq!(error.code,-32022);
        assert_eq!(error.data.unwrap()["supported"][0],VERSION);
    }

    #[test]
    fn server_discover_is_implemented() {
        let request = req("server/discover",None,VERSION);
        let result = dispatch(&request,&body("server/discover",None,VERSION),Path::new("/tmp")).unwrap();
        assert_eq!(result["supportedVersions"][0],VERSION);
        assert_eq!(result["capabilities"]["tools"]["listChanged"],false);
    }

    #[test]
    fn rejects_chunked_and_duplicate_http_headers() {
        let mut chunked = io::Cursor::new(b"POST /mcp HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec());
        assert!(read_request(&mut chunked).is_err());
        let mut duplicate = io::Cursor::new(b"POST /mcp HTTP/1.1\r\nHost: localhost\r\nHost: evil\r\nContent-Length: 0\r\n\r\n".to_vec());
        assert!(read_request(&mut duplicate).is_err());
    }
}
