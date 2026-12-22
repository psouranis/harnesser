//! `harn board`: a localhost-only browser dashboard for profiles, live and
//! recent agent activity, and profile permission rules.

use crate::board_data::{self, RuleEdit};
use harnesser_core::{util, Core, Error, OverlayKind, Result};
use harnesser_opencode::OpenCodeHarness;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const HTML: &str = include_str!("board.html");
const MAX_HEADER: usize = 16 * 1024;
const MAX_BODY: usize = 16 * 1024;
/// Editor saves may carry a full 256 KiB text file inside JSON (escapes can
/// expand a byte up to six times) plus the other request fields.
const MAX_EDITOR_BODY: usize = board_data::MAX_EDITOR_BYTES * 6 + 16 * 1024;
const MAX_JOB_BODY: usize = board_data::MAX_INSTALL_SOURCE * 6 + 16 * 1024;
const CSP: &str = "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; connect-src 'self'; img-src data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

struct Context {
    token: String,
    host: String,
    origin: String,
    /// Browser writes are serialized, so two edits with the same revision
    /// resolve to one success and one conflict instead of racing.
    writes: Mutex<()>,
    jobs: Arc<Mutex<JobState>>,
}

#[derive(Clone, Debug, Serialize)]
struct JobView {
    id: u64,
    action: String,
    profile: String,
    label: String,
    status: String,
    started_at: u64,
    finished_at: Option<u64>,
    result: Option<Value>,
    error: Option<String>,
}

#[derive(Default)]
struct JobState {
    next_id: u64,
    current: Option<JobView>,
}

struct Request {
    method: String,
    path: String,
    query: HashMap<String, String>,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

struct HttpError {
    status: u16,
    code: &'static str,
    message: &'static str,
}

impl HttpError {
    fn new(status: u16, code: &'static str, message: &'static str) -> Self {
        Self {
            status,
            code,
            message,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToggleRequest {
    profile: String,
    revision: u64,
    agent: String,
    disabled: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToggleItemRequest {
    profile: String,
    revision: u64,
    kind: String,
    id: String,
    disabled: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CloneRequest {
    source: String,
    revision: u64,
    new_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RenameRequest {
    profile: String,
    revision: u64,
    new_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProfileRevisionRequest {
    profile: String,
    revision: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FolderRequest {
    profile: String,
    action: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingRequest {
    profile: String,
    revision: u64,
    #[serde(default)]
    agent: Option<String>,
    key: String,
    #[serde(default)]
    raw: Option<String>,
    #[serde(default)]
    remove: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PinRequest {
    profile: String,
    revision: u64,
    plugin: String,
    pin: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AssetRequest {
    profile: String,
    revision: u64,
    kind: String,
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EditorSaveRequest {
    profile: String,
    revision: u64,
    target: String,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    id: Option<String>,
    hash: String,
    content: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TrimRequest {
    profile: String,
    revision: u64,
    items: Vec<board_data::TrimItem>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KeepRequest {
    profile: String,
    revision: u64,
    skill: String,
    keep: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AlertRequest {
    profile: String,
    revision: u64,
    alert: Option<u8>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JobRequest {
    profile: String,
    action: String,
    #[serde(default)]
    agent: Option<String>,
    #[serde(default)]
    plugin: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    replace: bool,
    #[serde(default)]
    from_catalog: bool,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    full: bool,
}

fn new_token() -> Result<String> {
    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut bytes))
        .map_err(|err| Error::io("read /dev/urandom", err))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Serve the dashboard on 127.0.0.1 until interrupted.
pub fn serve(core: &Core, port: u16) -> Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", port))
        .map_err(|err| Error::io(format!("bind 127.0.0.1:{port}"), err))?;
    let addr = listener
        .local_addr()
        .map_err(|err| Error::io("read board address", err))?;
    let host = format!("127.0.0.1:{}", addr.port());
    let origin = format!("http://{host}");
    let token = new_token()?;
    let url = format!("{origin}/#token={token}");
    println!("harn board: {url}");
    println!("Local only. Ctrl-C stops the board.");
    let _ = std::io::stdout().flush();
    let context = Context {
        token,
        host,
        origin,
        writes: Mutex::new(()),
        jobs: Arc::new(Mutex::new(JobState::default())),
    };
    std::thread::scope(|scope| -> Result<()> {
        for stream in listener.incoming() {
            match stream {
                Ok(stream) => {
                    let context = &context;
                    scope.spawn(move || {
                        let _ = handle_request(stream, core, context);
                    });
                }
                Err(err) => return Err(Error::io("accept board connection", err)),
            }
        }
        Ok(())
    })
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'%' => {
                let high = hex_value(*bytes.get(index + 1)?)?;
                let low = hex_value(*bytes.get(index + 2)?)?;
                out.push(high * 16 + low);
                index += 3;
            }
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

fn parse_query(raw: &str) -> std::result::Result<HashMap<String, String>, HttpError> {
    let mut query = HashMap::new();
    if raw.is_empty() {
        return Ok(query);
    }
    for pair in raw.split('&') {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let key = decode(key).ok_or_else(|| HttpError::new(400, "bad_request", "Invalid query"))?;
        let value =
            decode(value).ok_or_else(|| HttpError::new(400, "bad_request", "Invalid query"))?;
        query.insert(key, value);
    }
    Ok(query)
}

fn read_request(stream: &mut TcpStream) -> std::result::Result<Request, HttpError> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        if let Some(at) = find_bytes(&buffer, b"\r\n\r\n") {
            break at;
        }
        if buffer.len() > MAX_HEADER {
            return Err(HttpError::new(
                431,
                "headers_too_large",
                "Request headers are too large",
            ));
        }
        let read = stream
            .read(&mut chunk)
            .map_err(|_| HttpError::new(408, "timeout", "Request timed out"))?;
        if read == 0 {
            return Err(HttpError::new(400, "bad_request", "Incomplete request"));
        }
        buffer.extend_from_slice(&chunk[..read]);
    };
    if header_end > MAX_HEADER {
        return Err(HttpError::new(
            431,
            "headers_too_large",
            "Request headers are too large",
        ));
    }
    let head = String::from_utf8_lossy(&buffer[..header_end]);
    let mut lines = head.split("\r\n");
    let request_line = lines
        .next()
        .ok_or_else(|| HttpError::new(400, "bad_request", "Missing request line"))?;
    let mut parts = request_line.split_whitespace();
    let (Some(method), Some(target), Some(version)) = (parts.next(), parts.next(), parts.next())
    else {
        return Err(HttpError::new(400, "bad_request", "Malformed request line"));
    };
    if parts.next().is_some() || !(version == "HTTP/1.1" || version == "HTTP/1.0") {
        return Err(HttpError::new(400, "bad_request", "Malformed request line"));
    }
    let method = method.to_string();
    let target = target.to_string();
    let path_for_limit = target
        .split_once('?')
        .map(|(path, _)| path)
        .unwrap_or(&target);
    let max_body = if path_for_limit == "/api/editor/save" {
        MAX_EDITOR_BODY
    } else if path_for_limit == "/api/jobs" {
        MAX_JOB_BODY
    } else {
        MAX_BODY
    };
    let mut headers = HashMap::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| HttpError::new(400, "bad_request", "Malformed header"))?;
        let name = name.trim().to_ascii_lowercase();
        if name.is_empty() || headers.contains_key(&name) {
            return Err(HttpError::new(400, "bad_request", "Malformed header"));
        }
        headers.insert(name, value.trim().to_string());
    }
    if headers.contains_key("transfer-encoding") {
        return Err(HttpError::new(
            400,
            "bad_request",
            "Chunked requests are not supported",
        ));
    }
    let length = match headers.get("content-length") {
        Some(raw) => raw
            .parse::<usize>()
            .map_err(|_| HttpError::new(400, "bad_request", "Invalid content length"))?,
        None => 0,
    };
    if length > max_body {
        return Err(HttpError::new(
            413,
            "too_large",
            "Request body is too large",
        ));
    }
    let body_start = header_end + 4;
    let mut body = buffer[body_start..].to_vec();
    if body.len() > max_body {
        return Err(HttpError::new(
            413,
            "too_large",
            "Request body is too large",
        ));
    }
    while body.len() < length {
        let read = stream
            .read(&mut chunk)
            .map_err(|_| HttpError::new(408, "timeout", "Request timed out"))?;
        if read == 0 {
            return Err(HttpError::new(400, "bad_request", "Incomplete body"));
        }
        body.extend_from_slice(&chunk[..read]);
        if body.len() > max_body {
            return Err(HttpError::new(
                413,
                "too_large",
                "Request body is too large",
            ));
        }
    }
    body.truncate(length);
    let (path, query) = match target.split_once('?') {
        Some((path, raw)) => (path, parse_query(raw)?),
        None => (target.as_str(), HashMap::new()),
    };
    if !path.starts_with('/') {
        return Err(HttpError::new(400, "bad_request", "Invalid path"));
    }
    Ok(Request {
        method,
        path: path.to_string(),
        query,
        headers,
        body,
    })
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        409 => "Conflict",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        423 => "Locked",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        _ => "Error",
    }
}

fn respond(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &[u8],
    extra: &[(&str, &str)],
) -> std::io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n",
        reason(status),
        body.len()
    );
    for (name, value) in extra {
        head.push_str(name);
        head.push_str(": ");
        head.push_str(value);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

fn send_json(stream: &mut TcpStream, status: u16, value: &Value) -> std::io::Result<()> {
    let body = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
    respond(
        stream,
        status,
        "application/json; charset=utf-8",
        &body,
        &[],
    )
}

fn send_http_error(stream: &mut TcpStream, error: HttpError) -> std::io::Result<()> {
    send_json(
        stream,
        error.status,
        &json!({ "error": error.code, "message": error.message }),
    )
}

fn send_error(stream: &mut TcpStream, error: &Error) -> std::io::Result<()> {
    let (status, code, message) = match error {
        Error::ProfileNotFound(_) => (404, "not_found", error.to_string()),
        Error::InvalidProfileId(_) => (400, "invalid_profile", error.to_string()),
        Error::InvalidProfile { .. } => (400, "invalid_profile", error.to_string()),
        Error::InvalidInput(_) => (400, "invalid_input", error.to_string()),
        Error::Conflict(_) => (409, "conflict", error.to_string()),
        Error::Locked(_) => (423, "locked", error.to_string()),
        _ => (
            500,
            "internal",
            "Could not complete the request".to_string(),
        ),
    };
    send_json(
        stream,
        status,
        &json!({ "error": code, "message": message }),
    )
}

fn same_token(given: &str, expected: &str) -> bool {
    if given.len() != expected.len() {
        return false;
    }
    let mut diff = 0u8;
    for (left, right) in given.bytes().zip(expected.bytes()) {
        diff |= left ^ right;
    }
    diff == 0
}

fn require_json(request: &Request) -> std::result::Result<(), HttpError> {
    let content_type = request
        .headers
        .get("content-type")
        .map(|value| {
            value
                .split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase()
        })
        .unwrap_or_default();
    if content_type != "application/json" {
        return Err(HttpError::new(
            415,
            "unsupported_media_type",
            "Send application/json",
        ));
    }
    Ok(())
}

fn query_profile(request: &Request) -> std::result::Result<String, HttpError> {
    request
        .query
        .get("profile")
        .filter(|value| !value.is_empty())
        .cloned()
        .ok_or_else(|| HttpError::new(400, "bad_request", "Missing profile parameter"))
}

fn parse_days(request: &Request) -> std::result::Result<u64, HttpError> {
    match request.query.get("days") {
        None => Ok(30),
        Some(raw) => raw
            .parse::<u64>()
            .ok()
            .filter(|days| (1..=365).contains(days))
            .ok_or_else(|| HttpError::new(400, "bad_request", "days takes 1 to 365")),
    }
}

fn start_job(
    core: &Core,
    ctx: &Context,
    request: JobRequest,
) -> std::result::Result<Value, FlowError> {
    let profile = request.profile;
    core.profile(&profile).map_err(FlowError::Core)?;
    let action = request.action;
    let kind = match action.as_str() {
        "measure" => board_data::JobKind::Measure,
        "verify" => board_data::JobKind::Verify,
        "agent-prompt" => {
            let agent = request.agent.unwrap_or_default();
            if agent.is_empty() {
                return Err(FlowError::Core(Error::InvalidInput("missing agent".into())));
            }
            board_data::JobKind::AgentPrompt(agent)
        }
        "plugin-text" => {
            let plugin = request.plugin.unwrap_or_default();
            if plugin.is_empty() {
                return Err(FlowError::Core(Error::InvalidInput(
                    "missing plugin".into(),
                )));
            }
            board_data::JobKind::PluginText(plugin)
        }
        "prompt-latest" => board_data::JobKind::LatestPrompt(request.full),
        "overlay-install" => {
            let raw = request.kind.unwrap_or_default();
            let kind = OverlayKind::parse(&raw).ok_or_else(|| {
                FlowError::Core(Error::InvalidInput(format!("unknown overlay kind: {raw}")))
            })?;
            let source = request.source.unwrap_or_default().trim().to_string();
            let name = request
                .name
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty());
            board_data::JobKind::OverlayInstall(board_data::InstallArguments {
                kind,
                source,
                name,
                replace: request.replace,
                from_catalog: request.from_catalog,
            })
        }
        "overlay-update" => {
            let kind = match request
                .kind
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                Some(raw) => Some(OverlayKind::parse(raw).ok_or_else(|| {
                    FlowError::Core(Error::InvalidInput(format!("unknown overlay kind: {raw}")))
                })?),
                None => None,
            };
            let id = request
                .id
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty());
            board_data::JobKind::OverlayUpdate { kind, id }
        }
        other => {
            return Err(FlowError::Core(Error::InvalidInput(format!(
                "unknown job action: {other}"
            ))))
        }
    };
    let label = board_data::validate_job_request(core, &profile, &kind).map_err(FlowError::Core)?;
    let (id, view, kind) = {
        let mut state = ctx
            .jobs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(current) = &state.current {
            if current.status == "running" {
                return Err(FlowError::Core(Error::Conflict(format!(
                    "a job is already running: {}",
                    current.label
                ))));
            }
        }
        state.next_id = state.next_id.wrapping_add(1);
        let id = state.next_id;
        let view = JobView {
            id,
            action: action.clone(),
            profile: profile.clone(),
            label,
            status: "running".to_string(),
            started_at: util::now_unix(),
            finished_at: None,
            result: None,
            error: None,
        };
        state.current = Some(view.clone());
        (id, view, kind)
    };
    let jobs = ctx.jobs.clone();
    let roots = core.roots().clone();
    let job_profile = profile.clone();
    std::thread::spawn(move || {
        let core = Core::new(roots, Box::new(OpenCodeHarness));
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            board_data::run_job(&core, &job_profile, &kind)
        }))
        .unwrap_or_else(|_| Err(Error::InvalidInput("job stopped unexpectedly".into())));
        let mut state = jobs.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(job) = state.current.as_mut().filter(|job| job.id == id) {
            job.finished_at = Some(util::now_unix());
            match outcome {
                Ok(value) => {
                    job.status = "done".to_string();
                    job.result = Some(value);
                }
                Err(err) => {
                    job.status = "error".to_string();
                    job.error = Some(board_data::job_error_message(&err));
                }
            }
        }
    });
    Ok(json!({ "job": view }))
}

fn handle_request(mut stream: TcpStream, core: &Core, ctx: &Context) -> std::io::Result<()> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let request = match read_request(&mut stream) {
        Ok(request) => request,
        Err(error) => return send_http_error(&mut stream, error),
    };
    if request.headers.get("host").map(String::as_str) != Some(ctx.host.as_str()) {
        return send_http_error(
            &mut stream,
            HttpError::new(403, "forbidden", "Invalid Host header"),
        );
    }
    if let Some(origin) = request.headers.get("origin") {
        if origin != &ctx.origin {
            return send_http_error(
                &mut stream,
                HttpError::new(403, "forbidden", "Invalid Origin header"),
            );
        }
    }
    let is_api = request.path.starts_with("/api/");
    if is_api {
        if request.method == "POST" && request.headers.get("origin") != Some(&ctx.origin) {
            return send_http_error(
                &mut stream,
                HttpError::new(403, "forbidden", "Missing Origin header"),
            );
        }
        let token = request
            .headers
            .get("x-harn-token")
            .map(String::as_str)
            .unwrap_or_default();
        if !same_token(token, &ctx.token) {
            return send_http_error(
                &mut stream,
                HttpError::new(401, "unauthorized", "Missing or invalid token"),
            );
        }
    }
    let _write = (is_api && request.method == "POST").then(|| {
        ctx.writes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    });

    if request.path == "/" || request.path == "/index.html" {
        if request.method != "GET" {
            return send_http_error(
                &mut stream,
                HttpError::new(405, "method_not_allowed", "Use GET"),
            );
        }
        return respond(
            &mut stream,
            200,
            "text/html; charset=utf-8",
            HTML.as_bytes(),
            &[("Content-Security-Policy", CSP)],
        );
    }

    let known_path = matches!(
        request.path.as_str(),
        "/api/profiles"
            | "/api/board"
            | "/api/permissions"
            | "/api/agents/toggle"
            | "/api/inventory"
            | "/api/items/toggle"
            | "/api/items/remove"
            | "/api/plugins/pin"
            | "/api/profile/clone"
            | "/api/profile/rename"
            | "/api/profile/delete"
            | "/api/doctor"
            | "/api/folder/link"
            | "/api/settings"
            | "/api/settings/set"
            | "/api/overlay"
            | "/api/overlay/remove"
            | "/api/editor"
            | "/api/editor/save"
            | "/api/usage"
            | "/api/usage/trim"
            | "/api/usage/keep"
            | "/api/usage/alert"
            | "/api/prompt"
            | "/api/prompt/file"
            | "/api/search"
            | "/api/job"
            | "/api/jobs"
    );
    if !known_path {
        return send_http_error(&mut stream, HttpError::new(404, "not_found", "Not found"));
    }
    let result: std::result::Result<Value, FlowError> =
        match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/api/profiles") => {
                let folder =
                    std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
                board_data::profiles(core, &folder).map_err(FlowError::Core)
            }
            ("GET", "/api/board") => (|| {
                let profile = query_profile(&request)?;
                let days = parse_days(&request)?;
                board_data::snapshot(core, &profile, days, util::now_unix())
                    .map_err(FlowError::Core)
            })(),
            ("GET", "/api/permissions") => (|| {
                let profile = query_profile(&request)?;
                board_data::permissions(core, &profile).map_err(FlowError::Core)
            })(),
            ("POST", "/api/agents/toggle") => (|| {
                require_json(&request)?;
                let body: ToggleRequest = serde_json::from_slice(&request.body).map_err(|_| {
                    HttpError::new(400, "invalid_request", "Invalid toggle request")
                })?;
                board_data::toggle_agent(
                    core,
                    &body.profile,
                    body.revision,
                    &body.agent,
                    body.disabled,
                )
                .map_err(FlowError::Core)
            })(),
            ("POST", "/api/permissions") => (|| {
                require_json(&request)?;
                let edit: RuleEdit = serde_json::from_slice(&request.body)
                    .map_err(|_| HttpError::new(400, "invalid_request", "Invalid rule request"))?;
                board_data::apply_rule_edit(core, edit).map_err(FlowError::Core)
            })(),
            ("GET", "/api/inventory") => (|| {
                let profile = query_profile(&request)?;
                board_data::inventory_view(core, &profile).map_err(FlowError::Core)
            })(),
            ("POST", "/api/items/toggle") => (|| {
                require_json(&request)?;
                let body: ToggleItemRequest = serde_json::from_slice(&request.body)
                    .map_err(|_| HttpError::new(400, "invalid_request", "Invalid item request"))?;
                board_data::toggle_item(
                    core,
                    &body.profile,
                    body.revision,
                    &body.kind,
                    &body.id,
                    body.disabled,
                )
                .map_err(FlowError::Core)
            })(),
            ("POST", "/api/items/remove") => (|| {
                require_json(&request)?;
                let body: AssetRequest = serde_json::from_slice(&request.body).map_err(|_| {
                    HttpError::new(400, "invalid_request", "Invalid remove request")
                })?;
                board_data::remove_asset(core, &body.profile, body.revision, &body.kind, &body.id)
                    .map_err(FlowError::Core)
            })(),
            ("POST", "/api/plugins/pin") => (|| {
                require_json(&request)?;
                let body: PinRequest = serde_json::from_slice(&request.body)
                    .map_err(|_| HttpError::new(400, "invalid_request", "Invalid pin request"))?;
                board_data::pin_plugin(core, &body.profile, body.revision, &body.plugin, body.pin)
                    .map_err(FlowError::Core)
            })(),
            ("POST", "/api/profile/clone") => (|| {
                require_json(&request)?;
                let body: CloneRequest = serde_json::from_slice(&request.body)
                    .map_err(|_| HttpError::new(400, "invalid_request", "Invalid clone request"))?;
                board_data::clone_profile_action(core, &body.source, body.revision, &body.new_id)
                    .map_err(FlowError::Core)
            })(),
            ("POST", "/api/profile/rename") => (|| {
                require_json(&request)?;
                let body: RenameRequest = serde_json::from_slice(&request.body).map_err(|_| {
                    HttpError::new(400, "invalid_request", "Invalid rename request")
                })?;
                board_data::rename_profile_action(core, &body.profile, body.revision, &body.new_id)
                    .map_err(FlowError::Core)
            })(),
            ("POST", "/api/profile/delete") => (|| {
                require_json(&request)?;
                let body: ProfileRevisionRequest =
                    serde_json::from_slice(&request.body).map_err(|_| {
                        HttpError::new(400, "invalid_request", "Invalid delete request")
                    })?;
                board_data::delete_profile_action(core, &body.profile, body.revision)
                    .map_err(FlowError::Core)
            })(),
            ("GET", "/api/doctor") => (|| {
                let profile = query_profile(&request)?;
                board_data::doctor_view(core, &profile).map_err(FlowError::Core)
            })(),
            ("POST", "/api/folder/link") => (|| {
                require_json(&request)?;
                let body: FolderRequest = serde_json::from_slice(&request.body).map_err(|_| {
                    HttpError::new(400, "invalid_request", "Invalid folder request")
                })?;
                let folder = std::env::current_dir().map_err(|_| {
                    FlowError::Http(HttpError::new(500, "internal", "No current folder"))
                })?;
                board_data::folder_link_action(core, &body.profile, &body.action, &folder)
                    .map_err(FlowError::Core)
            })(),
            ("GET", "/api/settings") => (|| {
                let profile = query_profile(&request)?;
                let agent = request
                    .query
                    .get("agent")
                    .map(String::as_str)
                    .filter(|value| !value.is_empty());
                board_data::settings_view(core, &profile, agent).map_err(FlowError::Core)
            })(),
            ("POST", "/api/settings/set") => (|| {
                require_json(&request)?;
                let body: SettingRequest = serde_json::from_slice(&request.body).map_err(|_| {
                    HttpError::new(400, "invalid_request", "Invalid setting request")
                })?;
                board_data::set_setting(
                    core,
                    &body.profile,
                    body.revision,
                    body.agent.as_deref().filter(|value| !value.is_empty()),
                    &body.key,
                    body.raw.as_deref(),
                    body.remove,
                )
                .map_err(FlowError::Core)
            })(),
            ("GET", "/api/overlay") => (|| {
                let profile = query_profile(&request)?;
                board_data::overlay_view(core, &profile).map_err(FlowError::Core)
            })(),
            ("POST", "/api/overlay/remove") => (|| {
                require_json(&request)?;
                let body: AssetRequest = serde_json::from_slice(&request.body).map_err(|_| {
                    HttpError::new(400, "invalid_request", "Invalid overlay remove request")
                })?;
                board_data::overlay_remove(core, &body.profile, body.revision, &body.kind, &body.id)
                    .map_err(FlowError::Core)
            })(),
            ("GET", "/api/editor") => (|| {
                let profile = query_profile(&request)?;
                let target = request
                    .query
                    .get("target")
                    .map(String::as_str)
                    .unwrap_or("profile");
                let kind = request.query.get("kind").map(String::as_str);
                let id = request.query.get("id").map(String::as_str);
                board_data::editor_read(core, &profile, target, kind, id).map_err(FlowError::Core)
            })(),
            ("POST", "/api/editor/save") => (|| {
                require_json(&request)?;
                let body: EditorSaveRequest =
                    serde_json::from_slice(&request.body).map_err(|_| {
                        HttpError::new(400, "invalid_request", "Invalid editor save request")
                    })?;
                board_data::editor_save(
                    core,
                    &body.profile,
                    body.revision,
                    &body.target,
                    body.kind.as_deref(),
                    body.id.as_deref(),
                    &body.hash,
                    &body.content,
                )
                .map_err(FlowError::Core)
            })(),
            ("GET", "/api/usage") => (|| {
                let profile = query_profile(&request)?;
                let scope = request
                    .query
                    .get("scope")
                    .map(String::as_str)
                    .unwrap_or("profile");
                let days = parse_days(&request)?;
                board_data::usage_view(core, &profile, scope, days).map_err(FlowError::Core)
            })(),
            ("POST", "/api/usage/trim") => (|| {
                require_json(&request)?;
                let body: TrimRequest = serde_json::from_slice(&request.body)
                    .map_err(|_| HttpError::new(400, "invalid_request", "Invalid trim request"))?;
                board_data::apply_trim(core, &body.profile, body.revision, &body.items)
                    .map_err(FlowError::Core)
            })(),
            ("POST", "/api/usage/keep") => (|| {
                require_json(&request)?;
                let body: KeepRequest = serde_json::from_slice(&request.body)
                    .map_err(|_| HttpError::new(400, "invalid_request", "Invalid keep request"))?;
                board_data::keep_skill(core, &body.profile, body.revision, &body.skill, body.keep)
                    .map_err(FlowError::Core)
            })(),
            ("POST", "/api/usage/alert") => (|| {
                require_json(&request)?;
                let body: AlertRequest = serde_json::from_slice(&request.body)
                    .map_err(|_| HttpError::new(400, "invalid_request", "Invalid alert request"))?;
                board_data::set_alert(core, &body.profile, body.revision, body.alert)
                    .map_err(FlowError::Core)
            })(),
            ("GET", "/api/prompt") => (|| {
                let profile = query_profile(&request)?;
                board_data::prompt_view(core, &profile, util::now_unix()).map_err(FlowError::Core)
            })(),
            ("GET", "/api/search") => (|| {
                let profile = query_profile(&request)?;
                let query = request
                    .query
                    .get("q")
                    .map(String::as_str)
                    .unwrap_or_default();
                board_data::search_view(core, &profile, query).map_err(FlowError::Core)
            })(),
            ("GET", "/api/prompt/file") => (|| {
                let profile = query_profile(&request)?;
                let key = request
                    .query
                    .get("key")
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| HttpError::new(400, "bad_request", "Missing key parameter"))?;
                board_data::prompt_file_read(core, &profile, key).map_err(FlowError::Core)
            })(),
            ("GET", "/api/job") => (|| {
                let wanted = match request.query.get("id").map(String::as_str) {
                    Some(raw) if !raw.is_empty() => Some(
                        raw.parse::<u64>()
                            .map_err(|_| HttpError::new(400, "bad_request", "Invalid job id"))?,
                    ),
                    _ => None,
                };
                let state = ctx
                    .jobs
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let job = match (wanted, &state.current) {
                    (Some(id), Some(job)) if job.id == id => Some(job.clone()),
                    (None, Some(job)) => Some(job.clone()),
                    _ => None,
                };
                drop(state);
                Ok(json!({ "job": job }))
            })(),
            ("POST", "/api/jobs") => (|| {
                require_json(&request)?;
                let body: JobRequest = serde_json::from_slice(&request.body)
                    .map_err(|_| HttpError::new(400, "invalid_request", "Invalid job request"))?;
                start_job(core, ctx, body)
            })(),
            _ => {
                return send_http_error(
                    &mut stream,
                    HttpError::new(405, "method_not_allowed", "Method not allowed"),
                )
            }
        };
    match result {
        Ok(value) => send_json(&mut stream, 200, &value),
        Err(FlowError::Http(error)) => send_http_error(&mut stream, error),
        Err(FlowError::Core(error)) => send_error(&mut stream, &error),
    }
}

enum FlowError {
    Http(HttpError),
    Core(Error),
}

impl From<HttpError> for FlowError {
    fn from(error: HttpError) -> Self {
        Self::Http(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use harnesser_core::domain::{
        Inventory, Item, ItemKind, PermissionEffect, PermissionRule, Profile, RemovalReport, Source,
    };
    use harnesser_core::ports::{
        ApplyMode, ApplyReport, Harness, LaunchRequest, LaunchSpec, Plan, ReloadHint, ScanContext,
    };
    use harnesser_core::Roots;
    use std::net::Shutdown;
    use std::path::{Path, PathBuf};

    struct TestHarness;

    impl Harness for TestHarness {
        fn id(&self) -> &'static str {
            "opencode"
        }
        fn scan(&self, _ctx: &ScanContext) -> Result<Inventory> {
            Ok(Inventory {
                harness: "opencode".into(),
                source_dir: PathBuf::from("/tmp/harn-board-catalog"),
                items: vec![Item {
                    id: "coder".into(),
                    kind: ItemKind::Agent,
                    name: "coder".into(),
                    description: "Local coder".into(),
                    source: Source::Builtin,
                    path: None,
                    policy: None,
                    detail: Some("mode subagent · model local/qwen4".into()),
                    shadows_catalog: false,
                }],
                warnings: vec![],
            })
        }
        fn plan(
            &self,
            _profile: &Profile,
            _inventory: &Inventory,
            dest: &Path,
            _overlay: Option<&Path>,
        ) -> Result<Plan> {
            Ok(Plan {
                profile_id: String::new(),
                harness: "opencode".into(),
                dest: dest.to_path_buf(),
                links: vec![],
                files: vec![],
                managed_dirs: vec![],
                overrides: json!({}),
                warnings: vec![],
            })
        }
        fn apply(&self, _plan: &Plan, _mode: ApplyMode) -> Result<ApplyReport> {
            Ok(ApplyReport {
                changed: vec![],
                warnings: vec![],
                reload: ReloadHint::None,
            })
        }
        fn launch_spec(&self, _plan: &Plan, _request: &LaunchRequest) -> Result<LaunchSpec> {
            unreachable!()
        }
        fn remove(
            &self,
            _config_dir: &Path,
            _item: &Item,
            _backup_dir: &Path,
        ) -> Result<RemovalReport> {
            unreachable!()
        }
    }

    fn temp_core(name: &str) -> (Core, PathBuf) {
        let home = std::env::temp_dir().join(format!(
            "harn-board-{name}-{}-{}",
            std::process::id(),
            util::now_unix()
        ));
        let _ = std::fs::remove_dir_all(&home);
        let core = Core::new(Roots::for_home(&home), Box::new(TestHarness));
        (core, home)
    }

    fn context() -> Context {
        Context {
            token: "test-token".into(),
            host: "127.0.0.1:4321".into(),
            origin: "http://127.0.0.1:4321".into(),
            writes: Mutex::new(()),
            jobs: Arc::new(Mutex::new(JobState::default())),
        }
    }

    fn request(core: &Core, ctx: &Context, raw: &str) -> (u16, String) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let mut client = TcpStream::connect(addr).unwrap();
        let (server, _) = listener.accept().unwrap();
        client.write_all(raw.as_bytes()).unwrap();
        client.shutdown(Shutdown::Write).unwrap();
        handle_request(server, core, ctx).unwrap();
        let mut response = Vec::new();
        client.read_to_end(&mut response).unwrap();
        let text = String::from_utf8_lossy(&response).to_string();
        let status = text
            .split_whitespace()
            .nth(1)
            .and_then(|value| value.parse::<u16>().ok())
            .unwrap_or(0);
        let body = text
            .split_once("\r\n\r\n")
            .map(|(_, body)| body.to_string())
            .unwrap_or_default();
        (status, body)
    }

    fn get(ctx: &Context, path: &str) -> String {
        format!(
            "GET {path} HTTP/1.1\r\nHost: {}\r\nX-Harn-Token: {}\r\n\r\n",
            ctx.host, ctx.token
        )
    }

    fn post(ctx: &Context, path: &str, body: &str) -> String {
        format!(
            "POST {path} HTTP/1.1\r\nHost: {}\r\nOrigin: {}\r\nX-Harn-Token: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            ctx.host, ctx.origin, ctx.token, body.len()
        )
    }

    fn body_json(body: &str) -> Value {
        serde_json::from_str(body).unwrap()
    }

    #[test]
    fn static_page_is_public_but_api_requires_the_token_and_host() {
        let (core, home) = temp_core("auth");
        core.save_profile("default", &Profile::default()).unwrap();
        let ctx = context();
        let (status, body) = request(
            &core,
            &ctx,
            &format!("GET / HTTP/1.1\r\nHost: {}\r\n\r\n", ctx.host),
        );
        assert_eq!(status, 200);
        assert!(body.to_lowercase().contains("<!doctype html"));

        let (status, _) = request(
            &core,
            &ctx,
            &format!("GET /api/profiles HTTP/1.1\r\nHost: {}\r\n\r\n", ctx.host),
        );
        assert_eq!(status, 401);
        let (status, _) = request(
            &core,
            &ctx,
            &format!(
                "GET /api/profiles HTTP/1.1\r\nHost: {}\r\nX-Harn-Token: wrong\r\n\r\n",
                ctx.host
            ),
        );
        assert_eq!(status, 401);
        let (status, _) = request(
            &core,
            &ctx,
            &format!(
                "GET /api/profiles HTTP/1.1\r\nHost: evil.example\r\nX-Harn-Token: {}\r\n\r\n",
                ctx.token
            ),
        );
        assert_eq!(status, 403);
        let (status, body) = request(&core, &ctx, &get(&ctx, "/api/profiles"));
        assert_eq!(status, 200);
        assert_eq!(body_json(&body)["profiles"][0]["id"], "default");

        let (status, _) = request(
            &core,
            &ctx,
            &format!(
                "GET /../etc/passwd HTTP/1.1\r\nHost: {}\r\nX-Harn-Token: {}\r\n\r\n",
                ctx.host, ctx.token
            ),
        );
        assert_eq!(status, 404);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn writes_need_origin_json_and_are_bounded() {
        let (core, home) = temp_core("writes");
        core.save_profile("default", &Profile::default()).unwrap();
        let ctx = context();
        let (status, body) = request(&core, &ctx, &get(&ctx, "/api/permissions?profile=default"));
        assert_eq!(status, 200);
        let revision = body_json(&body)["revision"].as_u64().unwrap();

        let no_origin = format!(
            "POST /api/permissions HTTP/1.1\r\nHost: {}\r\nX-Harn-Token: {}\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{{}}",
            ctx.host, ctx.token
        );
        let (status, _) = request(&core, &ctx, &no_origin);
        assert_eq!(status, 403);

        let bad_origin = format!(
            "POST /api/permissions HTTP/1.1\r\nHost: {}\r\nOrigin: http://evil.example\r\nX-Harn-Token: {}\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{{}}",
            ctx.host, ctx.token
        );
        let (status, _) = request(&core, &ctx, &bad_origin);
        assert_eq!(status, 403);

        let wrong_type = format!(
            "POST /api/permissions HTTP/1.1\r\nHost: {}\r\nOrigin: {}\r\nX-Harn-Token: {}\r\nContent-Type: text/plain\r\nContent-Length: 2\r\n\r\n{{}}",
            ctx.host, ctx.origin, ctx.token
        );
        let (status, _) = request(&core, &ctx, &wrong_type);
        assert_eq!(status, 415);

        let huge = format!(
            "POST /api/permissions HTTP/1.1\r\nHost: {}\r\nOrigin: {}\r\nX-Harn-Token: {}\r\nContent-Type: application/json\r\nContent-Length: 99999\r\n\r\n",
            ctx.host, ctx.origin, ctx.token
        );
        let (status, _) = request(&core, &ctx, &huge);
        assert_eq!(status, 413);

        let (status, _) = request(
            &core,
            &ctx,
            &format!(
                "GET /api/permissions HTTP/1.1\r\nHost: {}\r\nX-Harn-Token: {}\r\n\r\n",
                ctx.host, ctx.token
            ),
        );
        assert_eq!(status, 400);

        let _ = revision;
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn rule_editor_adds_edits_moves_deletes_and_rejects_conflicts() {
        let (core, home) = temp_core("rules");
        core.save_profile("default", &Profile::default()).unwrap();
        let ctx = context();
        let (status, body) = request(&core, &ctx, &get(&ctx, "/api/permissions?profile=default"));
        assert_eq!(status, 200);
        let first = body_json(&body);
        let revision1 = first["revision"].as_u64().unwrap();
        assert!(first["actions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|action| action["id"] == "shell"));

        let set = |revision: u64, original: Value, rule: Value| {
            json!({
                "op": "set",
                "profile": "default",
                "revision": revision,
                "original": original,
                "rule": rule,
            })
            .to_string()
        };
        let body1 = set(
            revision1,
            Value::Null,
            json!({"action": "shell", "resource": "git *", "effect": "allow"}),
        );
        let (status, reply) = request(&core, &ctx, &post(&ctx, "/api/permissions", &body1));
        assert_eq!(status, 200, "{reply}");
        let reply1 = body_json(&reply);
        let revision2 = reply1["revision"].as_u64().unwrap();
        assert_eq!(reply1["rules"][0]["resource"], "git *");

        let body2 = set(
            revision2,
            Value::Null,
            json!({"action": "shell", "resource": "*", "effect": "ask"}),
        );
        let (status, reply) = request(&core, &ctx, &post(&ctx, "/api/permissions", &body2));
        assert_eq!(status, 200, "{reply}");
        let reply2 = body_json(&reply);
        let revision3 = reply2["revision"].as_u64().unwrap();
        assert_eq!(reply2["rules"][0]["resource"], "*");
        assert_eq!(reply2["rules"][1]["resource"], "git *");

        // Moving and editing keeps the rule list valid and ordered.
        let body3 = set(
            revision3,
            json!({"action": "shell", "resource": "git *"}),
            json!({"action": "shell", "resource": "git status", "effect": "deny"}),
        );
        let (status, reply) = request(&core, &ctx, &post(&ctx, "/api/permissions", &body3));
        assert_eq!(status, 200, "{reply}");
        let reply3 = body_json(&reply);
        let revision4 = reply3["revision"].as_u64().unwrap();
        assert_eq!(reply3["rules"].as_array().unwrap().len(), 2);
        assert_eq!(reply3["rules"][1]["resource"], "git status");
        assert_eq!(reply3["rules"][1]["effect"], "deny");

        // A stale revision changes nothing.
        let stale = set(
            revision1,
            Value::Null,
            json!({"action": "shell", "resource": "rm *", "effect": "deny"}),
        );
        let (status, reply) = request(&core, &ctx, &post(&ctx, "/api/permissions", &stale));
        assert_eq!(status, 409, "{reply}");
        assert_eq!(core.profile("default").unwrap().permissions.len(), 2);

        // Missing original and delete of a missing rule are conflicts.
        let missing = set(
            revision4,
            json!({"action": "shell", "resource": "git *"}),
            json!({"action": "shell", "resource": "git status", "effect": "ask"}),
        );
        let (status, _) = request(&core, &ctx, &post(&ctx, "/api/permissions", &missing));
        assert_eq!(status, 409);
        let missing_delete = json!({
            "op": "delete", "profile": "default", "revision": revision4,
            "rule": {"action": "shell", "resource": "nope"}
        })
        .to_string();
        let (status, _) = request(
            &core,
            &ctx,
            &post(&ctx, "/api/permissions", &missing_delete),
        );
        assert_eq!(status, 409);

        let delete = json!({
            "op": "delete", "profile": "default", "revision": revision4,
            "rule": {"action": "shell", "resource": "git status"}
        })
        .to_string();
        let (status, reply) = request(&core, &ctx, &post(&ctx, "/api/permissions", &delete));
        assert_eq!(status, 200, "{reply}");
        let reply4 = body_json(&reply);
        assert_eq!(reply4["rules"].as_array().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn rule_editor_validates_requests_and_limits() {
        let (core, home) = temp_core("rulecheck");
        core.save_profile("default", &Profile::default()).unwrap();
        let ctx = context();
        let revision = core.profile_revision("default").unwrap();

        for (label, body) in [
            (
                "unknown effect",
                json!({"op":"set","profile":"default","revision":revision,"original":null,
                       "rule":{"action":"shell","resource":"*","effect":"maybe"}}),
            ),
            (
                "unknown action",
                json!({"op":"set","profile":"default","revision":revision,"original":null,
                       "rule":{"action":"nope","resource":"*","effect":"allow"}}),
            ),
            (
                "control characters",
                json!({"op":"set","profile":"default","revision":revision,"original":null,
                       "rule":{"action":"shell","resource":"a\u{7}b","effect":"allow"}}),
            ),
            (
                "long resource",
                json!({"op":"set","profile":"default","revision":revision,"original":null,
                       "rule":{"action":"shell","resource":"x".repeat(257),"effect":"allow"}}),
            ),
            (
                "extra field",
                json!({"op":"set","profile":"default","revision":revision,"original":null,
                       "rule":{"action":"shell","resource":"*","effect":"allow"},"extra":1}),
            ),
            (
                "unknown op",
                json!({"op":"move","profile":"default","revision":revision}),
            ),
        ] {
            let (status, reply) = request(
                &core,
                &ctx,
                &post(&ctx, "/api/permissions", &body.to_string()),
            );
            assert_eq!(status, 400, "{label}: {reply}");
            assert!(
                core.profile("default").unwrap().permissions.is_empty(),
                "{label}"
            );
        }

        let mut full = Profile::default();
        for index in 0..board_data::MAX_RULES {
            full.permissions.push(PermissionRule {
                action: "shell".into(),
                resource: format!("cmd{index}"),
                effect: harnesser_core::domain::PermissionEffect::Allow,
            });
        }
        core.save_profile("default", &full).unwrap();
        let revision = core.profile_revision("default").unwrap();
        let over = json!({"op":"set","profile":"default","revision":revision,"original":null,
            "rule":{"action":"shell","resource":"one-more","effect":"allow"}})
        .to_string();
        let (status, reply) = request(&core, &ctx, &post(&ctx, "/api/permissions", &over));
        assert_eq!(status, 400, "{reply}");
        assert_eq!(
            core.profile("default").unwrap().permissions.len(),
            board_data::MAX_RULES
        );
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn board_snapshot_and_agent_toggle_use_real_profile_data() {
        let (core, home) = temp_core("board");
        core.save_profile("default", &Profile::default()).unwrap();
        let ctx = context();
        let (status, body) = request(
            &core,
            &ctx,
            &get(&ctx, "/api/board?profile=default&days=30"),
        );
        assert_eq!(status, 200, "{body}");
        let snap = body_json(&body);
        assert_eq!(snap["agents"][0]["id"], "coder");
        assert_eq!(snap["agents"][0]["enabled"], true);
        assert_eq!(snap["agents"][0]["mode"], "subagent");
        assert_eq!(snap["agents"][0]["model"], "local/qwen4");
        assert_eq!(snap["usage"]["available"], false);
        assert_eq!(snap["activity"].as_array().unwrap().len(), 0);
        let revision = snap["revision"].as_u64().unwrap();

        let toggle = json!({
            "profile": "default", "revision": revision, "agent": "coder", "disabled": true
        })
        .to_string();
        let (status, reply) = request(&core, &ctx, &post(&ctx, "/api/agents/toggle", &toggle));
        assert_eq!(status, 200, "{reply}");
        let reply = body_json(&reply);
        assert_eq!(reply["enabled"], false);
        let (_, body) = request(
            &core,
            &ctx,
            &get(&ctx, "/api/board?profile=default&days=30"),
        );
        assert_eq!(body_json(&body)["agents"][0]["enabled"], false);

        let stale = json!({
            "profile": "default", "revision": revision, "agent": "coder", "disabled": false
        })
        .to_string();
        let (status, _) = request(&core, &ctx, &post(&ctx, "/api/agents/toggle", &stale));
        assert_eq!(status, 409);

        let unknown = json!({
            "profile": "default", "revision": core.profile_revision("default").unwrap(),
            "agent": "ghost", "disabled": true
        })
        .to_string();
        let (status, _) = request(&core, &ctx, &post(&ctx, "/api/agents/toggle", &unknown));
        assert_eq!(status, 400);

        let (status, _) = request(&core, &ctx, &get(&ctx, "/api/board?profile=ghost&days=30"));
        assert_eq!(status, 404);
        let (status, _) = request(&core, &ctx, &get(&ctx, "/api/board?profile=default&days=0"));
        assert_eq!(status, 400);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn moving_a_rule_keeps_its_position_and_refuses_an_existing_target() {
        let (core, home) = temp_core("move");
        let rule = |action: &str, resource: &str, effect| PermissionRule {
            action: action.into(),
            resource: resource.into(),
            effect,
        };
        let profile = Profile {
            permissions: vec![
                rule("shell", "*", PermissionEffect::Ask),
                rule("shell", "git *", PermissionEffect::Allow),
                rule("shell", "rm *", PermissionEffect::Allow),
            ],
            ..Default::default()
        };
        core.save_profile("default", &profile).unwrap();
        let ctx = context();
        let revision = core.profile_revision("default").unwrap();
        let body = json!({
            "op": "set", "profile": "default", "revision": revision,
            "original": {"action": "shell", "resource": "git *"},
            "rule": {"action": "edit", "resource": "git status", "effect": "deny"}
        })
        .to_string();
        let (status, reply) = request(&core, &ctx, &post(&ctx, "/api/permissions", &body));
        assert_eq!(status, 200, "{reply}");
        let reply = body_json(&reply);
        let rules: Vec<(&str, &str, &str)> = reply["rules"]
            .as_array()
            .unwrap()
            .iter()
            .map(|rule| {
                (
                    rule["action"].as_str().unwrap(),
                    rule["resource"].as_str().unwrap(),
                    rule["effect"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            rules,
            vec![
                ("shell", "*", "ask"),
                ("edit", "git status", "deny"),
                ("shell", "rm *", "allow"),
            ]
        );
        let revision = reply["revision"].as_u64().unwrap();
        let conflict = json!({
            "op": "set", "profile": "default", "revision": revision,
            "original": {"action": "shell", "resource": "rm *"},
            "rule": {"action": "shell", "resource": "*", "effect": "allow"}
        })
        .to_string();
        let (status, reply) = request(&core, &ctx, &post(&ctx, "/api/permissions", &conflict));
        assert_eq!(status, 409, "{reply}");
        assert_eq!(core.profile("default").unwrap().permissions.len(), 3);
        let _ = std::fs::remove_dir_all(&home);
    }

    fn connect_pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let client = TcpStream::connect(addr).unwrap();
        let (server, _) = listener.accept().unwrap();
        (client, server)
    }

    fn read_response(stream: &mut TcpStream) -> (u16, String) {
        let mut response = Vec::new();
        stream.read_to_end(&mut response).unwrap();
        let text = String::from_utf8_lossy(&response).to_string();
        let status = text
            .split_whitespace()
            .nth(1)
            .and_then(|value| value.parse::<u16>().ok())
            .unwrap_or(0);
        let body = text
            .split_once("\r\n\r\n")
            .map(|(_, body)| body.to_string())
            .unwrap_or_default();
        (status, body)
    }

    #[test]
    fn concurrent_rule_edits_with_one_revision_leave_one_winner() {
        let (core, home) = temp_core("concurrent");
        core.save_profile("default", &Profile::default()).unwrap();
        let ctx = context();
        let revision = core.profile_revision("default").unwrap();
        let body = |resource: &str| {
            post(
                &ctx,
                "/api/permissions",
                &json!({
                    "op": "set", "profile": "default", "revision": revision,
                    "original": null,
                    "rule": {"action": "shell", "resource": resource, "effect": "allow"}
                })
                .to_string(),
            )
        };
        let (mut client_a, server_a) = connect_pair();
        let (mut client_b, server_b) = connect_pair();
        client_a.write_all(body("first *").as_bytes()).unwrap();
        client_b.write_all(body("second *").as_bytes()).unwrap();
        let (response_a, response_b) = std::thread::scope(|scope| {
            let a = scope.spawn(|| handle_request(server_a, &core, &ctx).unwrap());
            let b = scope.spawn(|| handle_request(server_b, &core, &ctx).unwrap());
            a.join().unwrap();
            b.join().unwrap();
            (read_response(&mut client_a), read_response(&mut client_b))
        });
        let statuses = [response_a.0, response_b.0];
        let mut sorted = statuses;
        sorted.sort_unstable();
        assert_eq!(sorted, [200, 409], "{:?}", [&response_a, &response_b]);
        let saved = core.profile("default").unwrap();
        assert_eq!(saved.permissions.len(), 1);
        let winner = if response_a.0 == 200 {
            "first *"
        } else {
            "second *"
        };
        assert_eq!(saved.permissions[0].resource, winner);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn phase1_settings_items_profiles_editor_and_usage_routes() {
        let (core, home) = temp_core("phase1");
        let pin = harnesser_core::domain::PluginPin {
            name: "p".into(),
            spec: "github:p".into(),
            version: "1".into(),
            dir: home.join("pin"),
            hash: "abc".into(),
            source: None,
        };
        core.save_profile(
            "default",
            &Profile {
                description: "before".into(),
                plugins: vec![pin.clone()],
                ..Default::default()
            },
        )
        .unwrap();
        let ctx = context();
        let (status, body) = request(&core, &ctx, &get(&ctx, "/api/inventory?profile=default"));
        assert_eq!(status, 200, "{body}");
        let inv = body_json(&body);
        assert_eq!(inv["items"][0]["id"], "coder");
        let revision = inv["revision"].as_u64().unwrap();

        let toggle = json!({"profile":"default","revision":revision,"kind":"agents","id":"coder","disabled":true}).to_string();
        let (status, reply) = request(&core, &ctx, &post(&ctx, "/api/items/toggle", &toggle));
        assert_eq!(status, 200, "{reply}");
        assert!(core
            .profile("default")
            .unwrap()
            .disabled
            .agents
            .contains("coder"));
        let (status, _) = request(&core, &ctx, &post(&ctx, "/api/items/toggle", &toggle));
        assert_eq!(status, 409);
        let unknown = json!({"profile":"default","revision":core.profile_revision("default").unwrap(),"kind":"bogus","id":"x","disabled":true}).to_string();
        let (status, _) = request(&core, &ctx, &post(&ctx, "/api/items/toggle", &unknown));
        assert_eq!(status, 400);

        let (status, body) = request(&core, &ctx, &get(&ctx, "/api/settings?profile=default"));
        assert_eq!(status, 200, "{body}");
        let settings = body_json(&body);
        assert!(settings["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["key"] == "model"));
        let rev = settings["revision"].as_u64().unwrap();
        let set_model =
            json!({"profile":"default","revision":rev,"key":"model","raw":"local/test"})
                .to_string();
        let (status, reply) = request(&core, &ctx, &post(&ctx, "/api/settings/set", &set_model));
        assert_eq!(status, 200, "{reply}");
        let saved = core.profile("default").unwrap();
        assert_eq!(saved.settings["model"], "local/test");
        let rev = body_json(&reply)["revision"].as_u64().unwrap();
        let nested =
            json!({"profile":"default","revision":rev,"key":"tool_output.max_lines","raw":"50"})
                .to_string();
        let (status, reply) = request(&core, &ctx, &post(&ctx, "/api/settings/set", &nested));
        assert_eq!(status, 200, "{reply}");
        assert_eq!(
            core.profile("default").unwrap().settings["tool_output"]["max_lines"],
            50
        );
        let rev = body_json(&reply)["revision"].as_u64().unwrap();
        let secret = json!({"profile":"default","revision":rev,"key":"provider","raw":"{\"apiKey\":\"sk-supersecret\"}"}).to_string();
        let (status, _) = request(&core, &ctx, &post(&ctx, "/api/settings/set", &secret));
        assert_eq!(status, 400);
        assert!(core
            .profile("default")
            .unwrap()
            .settings
            .get("provider")
            .is_none());
        let agent_set = json!({"profile":"default","revision":rev,"agent":"coder","key":"model","raw":"local/coder"}).to_string();
        let (status, reply) = request(&core, &ctx, &post(&ctx, "/api/settings/set", &agent_set));
        assert_eq!(status, 200, "{reply}");
        assert_eq!(
            core.profile("default").unwrap().agents["coder"]["model"],
            "local/coder"
        );
        let rev = body_json(&reply)["revision"].as_u64().unwrap();
        let remove =
            json!({"profile":"default","revision":rev,"key":"tool_output.max_lines","remove":true})
                .to_string();
        let (status, _) = request(&core, &ctx, &post(&ctx, "/api/settings/set", &remove));
        assert_eq!(status, 200);
        let saved = core.profile("default").unwrap();
        assert!(saved
            .settings
            .get("tool_output")
            .and_then(|value| value.get("max_lines"))
            .is_none());

        let rev = core.profile_revision("default").unwrap();
        let alert = json!({"profile":"default","revision":rev,"alert":8}).to_string();
        let (status, reply) = request(&core, &ctx, &post(&ctx, "/api/usage/alert", &alert));
        assert_eq!(status, 200, "{reply}");
        assert_eq!(core.profile("default").unwrap().usage.threshold(), 8);
        let rev = body_json(&reply)["revision"].as_u64().unwrap();
        let reset = json!({"profile":"default","revision":rev,"alert":null}).to_string();
        let (status, _) = request(&core, &ctx, &post(&ctx, "/api/usage/alert", &reset));
        assert_eq!(status, 200);
        assert_eq!(core.profile("default").unwrap().usage.threshold(), 5);
        let bad = json!({"profile":"default","revision":core.profile_revision("default").unwrap(),"alert":101}).to_string();
        let (status, _) = request(&core, &ctx, &post(&ctx, "/api/usage/alert", &bad));
        assert_eq!(status, 400);

        let (status, body) = request(&core, &ctx, &get(&ctx, "/api/doctor?profile=default"));
        assert_eq!(status, 200, "{body}");
        assert_eq!(body_json(&body)["profile"], "default");
        let (status, body) = request(&core, &ctx, &get(&ctx, "/api/overlay?profile=default"));
        assert_eq!(status, 200, "{body}");
        assert_eq!(body_json(&body)["items"].as_array().unwrap().len(), 0);
        let (status, body) = request(
            &core,
            &ctx,
            &get(&ctx, "/api/usage?profile=default&scope=profile"),
        );
        assert_eq!(status, 200, "{body}");
        assert_eq!(body_json(&body)["available"], false);

        // In-browser editor reads raw profile JSON, saves with pins kept, and blocks secrets.
        let (status, body) = request(
            &core,
            &ctx,
            &get(&ctx, "/api/editor?profile=default&target=profile"),
        );
        assert_eq!(status, 200, "{body}");
        let editor = body_json(&body);
        let mut edited: Value = serde_json::from_str(editor["content"].as_str().unwrap()).unwrap();
        edited["description"] = json!("after");
        let save = json!({
            "profile":"default","revision":editor["revision"],"target":"profile",
            "hash":editor["hash"],"content":edited.to_string()
        })
        .to_string();
        let (status, reply) = request(&core, &ctx, &post(&ctx, "/api/editor/save", &save));
        assert_eq!(status, 200, "{reply}");
        let saved = core.profile("default").unwrap();
        assert_eq!(saved.description, "after");
        assert_eq!(saved.plugins, vec![pin]);
        let (_, body) = request(
            &core,
            &ctx,
            &get(&ctx, "/api/editor?profile=default&target=profile"),
        );
        let editor = body_json(&body);
        let mut sneaky: Value = serde_json::from_str(editor["content"].as_str().unwrap()).unwrap();
        sneaky["settings"] = json!({"provider": {"apiKey": "sk-supersecret-value"}});
        let bad_save = json!({
            "profile":"default","revision":editor["revision"],"target":"profile",
            "hash":editor["hash"],"content":sneaky.to_string()
        })
        .to_string();
        let (status, _) = request(&core, &ctx, &post(&ctx, "/api/editor/save", &bad_save));
        assert_eq!(status, 400);
        let (status, _) = request(
            &core,
            &ctx,
            &get(
                &ctx,
                "/api/editor?profile=default&target=asset&kind=agents&id=coder",
            ),
        );
        assert_eq!(status, 400);

        // Clone, rename and delete with revisions.
        let rev = core.profile_revision("default").unwrap();
        let clone = json!({"source":"default","revision":rev,"new_id":"copy"}).to_string();
        let (status, reply) = request(&core, &ctx, &post(&ctx, "/api/profile/clone", &clone));
        assert_eq!(status, 200, "{reply}");
        assert!(core.profile("copy").is_ok());
        let (status, _) = request(&core, &ctx, &post(&ctx, "/api/profile/clone", &clone));
        assert_eq!(status, 400);
        let stale_clone =
            json!({"source":"default","revision":rev - 1,"new_id":"other"}).to_string();
        let (status, _) = request(&core, &ctx, &post(&ctx, "/api/profile/clone", &stale_clone));
        assert_eq!(status, 409);
        let rename = json!({"profile":"copy","revision":core.profile_revision("copy").unwrap(),"new_id":"copy2"}).to_string();
        let (status, reply) = request(&core, &ctx, &post(&ctx, "/api/profile/rename", &rename));
        assert_eq!(status, 200, "{reply}");
        assert!(core.profile("copy2").is_ok());
        let delete = json!({"profile":"copy2","revision":core.profile_revision("copy2").unwrap()})
            .to_string();
        let (status, reply) = request(&core, &ctx, &post(&ctx, "/api/profile/delete", &delete));
        assert_eq!(status, 200, "{reply}");
        assert!(core.profile("copy2").is_err());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn editor_save_accepts_large_text_and_other_writes_stay_bounded() {
        let (core, home) = temp_core("largebody");
        core.save_profile("default", &Profile::default()).unwrap();
        let ctx = context();
        let (status, body) = request(&core, &ctx, &get(&ctx, "/api/profiles"));
        assert_eq!(status, 200, "{body}");
        let folder = body_json(&body)["folder"].as_str().unwrap().to_string();
        assert!(!folder.starts_with('/'), "{folder}");
        assert!(!folder.contains(&home.display().to_string()), "{folder}");

        let (status, body) = request(
            &core,
            &ctx,
            &get(&ctx, "/api/editor?profile=default&target=profile"),
        );
        assert_eq!(status, 200, "{body}");
        let editor = body_json(&body);
        let mut edited: Value = serde_json::from_str(editor["content"].as_str().unwrap()).unwrap();
        edited["description"] = json!("x".repeat(20_000));
        let save = json!({
            "profile":"default","revision":editor["revision"],"target":"profile",
            "hash":editor["hash"],"content":edited.to_string()
        })
        .to_string();
        assert!(save.len() > MAX_BODY);
        let (status, reply) = request(&core, &ctx, &post(&ctx, "/api/editor/save", &save));
        assert_eq!(status, 200, "{reply}");
        assert_eq!(core.profile("default").unwrap().description.len(), 20_000);

        let (status, body) = request(
            &core,
            &ctx,
            &get(&ctx, "/api/editor?profile=default&target=profile"),
        );
        assert_eq!(status, 200, "{body}");
        let editor = body_json(&body);
        let too_big = json!({
            "profile":"default","revision":editor["revision"],"target":"profile",
            "hash":editor["hash"],"content":"x".repeat(board_data::MAX_EDITOR_BYTES + 1)
        })
        .to_string();
        let (status, _) = request(&core, &ctx, &post(&ctx, "/api/editor/save", &too_big));
        assert_eq!(status, 400);

        let other = format!(
            "POST /api/permissions HTTP/1.1\r\nHost: {}\r\nOrigin: {}\r\nX-Harn-Token: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            ctx.host,
            ctx.origin,
            ctx.token,
            MAX_BODY + 1
        );
        let (status, _) = request(&core, &ctx, &other);
        assert_eq!(status, 413);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn phase2_prompt_views_and_job_routes() {
        let (core, home) = temp_core("phase2");
        core.save_profile("default", &Profile::default()).unwrap();
        let ctx = context();
        let dir = core.roots().state_dir.join("context");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("default.json"),
            json!({
                "profile":"default","measured_prompt":1000,
                "parts":[["Base harness prompt",600],["/AGENTS.md",400]],
                "measured_at":123
            })
            .to_string(),
        )
        .unwrap();
        let (status, body) = request(&core, &ctx, &get(&ctx, "/api/prompt?profile=default"));
        assert_eq!(status, 200, "{body}");
        let prompt = body_json(&body);
        assert_eq!(prompt["measured"], true);
        assert!(prompt["rows"].as_array().unwrap().len() >= 2);
        assert!(!body.contains(&home.display().to_string()), "{body}");
        let key = prompt["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|file| file["name"] == "default.json")
            .unwrap()["key"]
            .as_str()
            .unwrap();
        let (status, body) = request(
            &core,
            &ctx,
            &get(&ctx, &format!("/api/prompt/file?profile=default&key={key}")),
        );
        assert_eq!(status, 200, "{body}");
        let file = body_json(&body);
        assert!(file["text"].as_str().unwrap().contains("\"harness\""));
        let (status, _) = request(
            &core,
            &ctx,
            &get(&ctx, "/api/prompt/file?profile=default&key=999"),
        );
        assert_eq!(status, 400);

        let bad = json!({
            "profile":"default","action":"overlay-install","kind":"plugins",
            "source":"/etc/passwd"
        })
        .to_string();
        let (status, reply) = request(&core, &ctx, &post(&ctx, "/api/jobs", &bad));
        assert_eq!(status, 400, "{reply}");
        assert!(ctx.jobs.lock().unwrap().current.is_none());
        let unknown = json!({"profile":"default","action":"nonsense"}).to_string();
        let (status, _) = request(&core, &ctx, &post(&ctx, "/api/jobs", &unknown));
        assert_eq!(status, 400);
        let no_agent =
            json!({"profile":"default","action":"agent-prompt","agent":"missing"}).to_string();
        let (status, _) = request(&core, &ctx, &post(&ctx, "/api/jobs", &no_agent));
        assert_eq!(status, 400);

        {
            let mut state = ctx.jobs.lock().unwrap();
            state.next_id = 6;
            state.current = Some(JobView {
                id: 7,
                action: "measure".into(),
                profile: "default".into(),
                label: "Measuring default".into(),
                status: "running".into(),
                started_at: 1,
                finished_at: None,
                result: None,
                error: None,
            });
        }
        let (status, body) = request(&core, &ctx, &get(&ctx, "/api/job?id=7"));
        assert_eq!(status, 200);
        assert_eq!(body_json(&body)["job"]["id"], 7);
        let (status, body) = request(&core, &ctx, &get(&ctx, "/api/job?id=8"));
        assert_eq!(status, 200);
        assert!(body_json(&body)["job"].is_null());
        let update = json!({"profile":"default","action":"overlay-update"}).to_string();
        let (status, reply) = request(&core, &ctx, &post(&ctx, "/api/jobs", &update));
        assert_eq!(status, 409, "{reply}");
        ctx.jobs.lock().unwrap().current = None;

        let install = json!({
            "profile":"default","action":"overlay-install","kind":"mcps","name":"demo",
            "source":"{\"type\":\"local\",\"command\":[\"echo\"]}"
        })
        .to_string();
        let (status, reply) = request(&core, &ctx, &post(&ctx, "/api/jobs", &install));
        assert_eq!(status, 200, "{reply}");
        let id = body_json(&reply)["job"]["id"].as_u64().unwrap();
        let mut finished = None;
        for _ in 0..200 {
            std::thread::sleep(std::time::Duration::from_millis(25));
            let (status, body) = request(&core, &ctx, &get(&ctx, &format!("/api/job?id={id}")));
            assert_eq!(status, 200);
            let job = body_json(&body)["job"].clone();
            if job["status"] != "running" {
                finished = Some(job);
                break;
            }
        }
        let job = finished.expect("job finishes");
        assert_eq!(job["status"], "done", "{job}");
        assert_eq!(job["result"]["report"]["id"], "demo");
        assert!(core
            .roots()
            .overlay_dir("default")
            .join("mcp.json")
            .is_file());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn phase3_search_route_finds_profile_items_safely() {
        let (core, home) = temp_core("searchapi");
        core.save_profile("default", &Profile::default()).unwrap();
        let ctx = context();
        let (status, body) = request(
            &core,
            &ctx,
            &get(&ctx, "/api/search?profile=default&q=coder"),
        );
        assert_eq!(status, 200, "{body}");
        let results = body_json(&body);
        assert!(results["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| { row["type"] == "asset" && row["id"] == "coder" }));
        assert!(!body.contains(&home.display().to_string()), "{body}");
        let (status, body) = request(&core, &ctx, &get(&ctx, "/api/search?profile=default&q="));
        assert_eq!(status, 200);
        assert!(body_json(&body)["results"].as_array().unwrap().is_empty());
        let long = "x".repeat(101);
        let (status, _) = request(
            &core,
            &ctx,
            &get(&ctx, &format!("/api/search?profile=default&q={long}")),
        );
        assert_eq!(status, 400);
        let _ = std::fs::remove_dir_all(&home);
    }
}
