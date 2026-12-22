//! OpenAI-compatible facade over harn harness adapters.
//!
//! Each model id is a preset: harness/profile/agent/model. Chat completions
//! run through the profile's harness adapter (`Harness::chat`) and map the
//! assistant text to the OpenAI response shape. Conversation state maps each
//! chat to a harness session and persists under the harn state directory.

use harnesser_core::domain::{ItemKind, Source};
use harnesser_core::ports::{ApplyMode, Capability, ChatDelta, ChatDiff, ChatRequest, ChatUsage};
use harnesser_core::util::atomic_write;
use harnesser_core::{Core, Error, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const DEFAULT_HOST: &str = "127.0.0.1";
const DEFAULT_PORT: u16 = 8091;
const DEFAULT_TIMEOUT_SECS: u64 = 600;
const REQUEST_IO_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_HEADER: usize = 32 * 1024;
const MAX_BODY: usize = 8 * 1024 * 1024;

static NEXT_COMPLETION: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug)]
pub struct Config {
    pub host: String,
    pub port: u16,
    pub api_key: Option<String>,
    pub workspace: PathBuf,
    pub timeout: Duration,
    pub model_filter: Option<String>,
    pub label_prefix: String,
    pub banner: Option<String>,
}

impl Config {
    pub fn from_args(rest: &[String]) -> Result<Self> {
        let host = flag_value(rest, "--host")?.unwrap_or_else(|| DEFAULT_HOST.to_string());
        let port = match flag_value(rest, "--port")? {
            Some(raw) => raw
                .parse()
                .map_err(|_| Error::InvalidInput("--port takes 0 to 65535".into()))?,
            None => DEFAULT_PORT,
        };
        let mut api_key = flag_value(rest, "--api-key")?
            .or_else(|| std::env::var("HARNESSER_GATEWAY_API_KEY").ok())
            .or_else(|| std::env::var("HARNESSER_OPENAI_API_KEY").ok())
            .or_else(|| std::env::var("HARNESSER_API_KEY").ok())
            .filter(|key| !key.is_empty());
        if api_key.is_none() {
            let key_file = flag_value(rest, "--api-key-file")?
                .or_else(|| std::env::var("HARNESSER_GATEWAY_API_KEY_FILE").ok())
                .or_else(|| std::env::var("HARNESSER_OPENAI_API_KEY_FILE").ok())
                .filter(|path| !path.is_empty());
            if let Some(path) = key_file {
                let key = fs::read_to_string(&path)
                    .map_err(|err| Error::io(format!("read API key file {path}"), err))?
                    .trim()
                    .to_string();
                if key.is_empty() {
                    return Err(Error::InvalidInput(format!(
                        "API key file is empty: {path}"
                    )));
                }
                api_key = Some(key);
            }
        }
        let workspace = flag_value(rest, "--workspace")?
            .map(PathBuf::from)
            .unwrap_or(std::env::current_dir().map_err(|err| Error::io("current directory", err))?);
        if !workspace.is_dir() {
            return Err(Error::InvalidInput(format!(
                "workspace is not a directory: {}",
                workspace.display()
            )));
        }
        let timeout_secs = match flag_value(rest, "--timeout")? {
            Some(raw) => raw
                .parse::<u64>()
                .ok()
                .filter(|seconds| *seconds > 0)
                .ok_or_else(|| Error::InvalidInput("--timeout takes seconds above 0".into()))?,
            None => std::env::var("HARNESSER_GATEWAY_TIMEOUT_SECONDS")
                .or_else(|_| std::env::var("HARNESSER_OPENAI_TIMEOUT_SECONDS"))
                .ok()
                .and_then(|raw| raw.parse::<u64>().ok())
                .filter(|seconds| *seconds > 0)
                .unwrap_or(DEFAULT_TIMEOUT_SECS),
        };
        let model_filter = flag_value(rest, "--model-filter")?
            .or_else(|| std::env::var("HARNESSER_GATEWAY_MODEL_FILTER").ok())
            .or_else(|| std::env::var("HARNESSER_OPENAI_MODEL_FILTER").ok())
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        let mut label_prefix = flag_value(rest, "--label-prefix")?
            .or_else(|| std::env::var("HARNESSER_GATEWAY_LABEL_PREFIX").ok())
            .or_else(|| std::env::var("HARNESSER_OPENAI_LABEL_PREFIX").ok())
            .unwrap_or_default()
            .trim()
            .to_string();
        if !label_prefix.is_empty() {
            label_prefix.push(' ');
        }
        let banner = flag_value(rest, "--banner")?
            .or_else(|| std::env::var("HARNESSER_GATEWAY_BANNER").ok())
            .or_else(|| std::env::var("HARNESSER_OPENAI_BANNER").ok())
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        if !is_loopback(&host) && api_key.is_none() {
            return Err(Error::InvalidInput(
                "refusing a non-loopback bind without an API key; pass --api-key/--api-key-file or set HARNESSER_GATEWAY_API_KEY"
                    .into(),
            ));
        }
        Ok(Self {
            host,
            port,
            api_key,
            workspace,
            timeout: Duration::from_secs(timeout_secs),
            model_filter,
            label_prefix,
            banner,
        })
    }
}

fn is_loopback(host: &str) -> bool {
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let host = host
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(host);
    host.parse::<IpAddr>()
        .map(|addr| addr.is_loopback())
        .unwrap_or(false)
}

#[derive(Clone, Debug)]
struct Preset {
    id: String,
    profile: String,
    harness: String,
    agent: Option<String>,
    model: Option<String>,
    name: String,
    description: String,
    tags: Vec<String>,
}

#[derive(Clone, Debug, Default)]
struct AgentMeta {
    description: String,
    mode: Option<String>,
}

#[derive(Clone, Debug, Default)]
struct ModelMeta {
    label: String,
    context: Option<u64>,
    output: Option<u64>,
}

struct OpenAiState {
    sessions_path: PathBuf,
    sessions: Mutex<HashMap<String, String>>,
    locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl OpenAiState {
    fn load(path: PathBuf) -> Self {
        let sessions = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<HashMap<String, String>>(&bytes).ok())
            .unwrap_or_default();
        Self {
            sessions_path: path,
            sessions: Mutex::new(sessions),
            locks: Mutex::new(HashMap::new()),
        }
    }

    fn lock_for(&self, key: &str) -> Arc<Mutex<()>> {
        let mut locks = self
            .locks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        locks
            .entry(key.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    fn session(&self, key: &str) -> Option<String> {
        self.sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(key)
            .cloned()
    }

    fn remember(&self, key: &str, session_id: &str) {
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if sessions.get(key).map(String::as_str) == Some(session_id) {
            return;
        }
        sessions.insert(key.to_string(), session_id.to_string());
        if let Ok(mut bytes) = serde_json::to_vec_pretty(&*sessions) {
            bytes.push(b'\n');
            if let Err(err) = atomic_write(&self.sessions_path, &bytes, 0o600) {
                eprintln!("harn gateway: could not persist session map: {err}");
            }
        }
    }
}

pub fn serve(core: &Core, config: Config) -> Result<()> {
    let listener = TcpListener::bind((config.host.as_str(), config.port))
        .map_err(|err| Error::io(format!("bind {}:{}", config.host, config.port), err))?;
    let addr = listener
        .local_addr()
        .map_err(|err| Error::io("read openai address", err))?;
    let state = OpenAiState::load(core.roots().state_dir.join("openai/sessions.json"));
    println!("harn gateway: {}", base_url(&config.host, addr.port()));
    println!("Workspace: {}", config.workspace.display());
    println!("Turn timeout: {}s", config.timeout.as_secs());
    if config.api_key.is_some() {
        println!("API key required (Authorization: Bearer …)");
    } else if is_loopback(&config.host) {
        println!("No API key set (loopback only).");
    }
    let _ = std::io::stdout().flush();
    std::thread::scope(|scope| -> Result<()> {
        for stream in listener.incoming() {
            match stream {
                Ok(stream) => {
                    let config = &config;
                    let state = &state;
                    scope.spawn(move || {
                        let _ = handle_connection(stream, core, state, config);
                    });
                }
                Err(err) => return Err(Error::io("accept openai connection", err)),
            }
        }
        Ok(())
    })
}

fn base_url(host: &str, port: u16) -> String {
    let host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    format!("http://{host}:{port}/v1")
}

struct Request {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn read_request(stream: &mut TcpStream) -> Result<Request> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 8192];
    let header_end = loop {
        if let Some(at) = find_bytes(&buffer, b"\r\n\r\n") {
            if at > MAX_HEADER {
                return Err(Error::InvalidInput("request headers too large".into()));
            }
            break at;
        }
        if buffer.len() > MAX_HEADER {
            return Err(Error::InvalidInput("request headers too large".into()));
        }
        let n = stream
            .read(&mut chunk)
            .map_err(|err| Error::io("read request", err))?;
        if n == 0 {
            return Err(Error::InvalidInput("incomplete request".into()));
        }
        buffer.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buffer[..header_end]);
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_string();
    let path = parts.next().unwrap_or_default().to_string();
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    if headers
        .get("expect")
        .is_some_and(|value| value.eq_ignore_ascii_case("100-continue"))
    {
        stream
            .write_all(b"HTTP/1.1 100 Continue\r\n\r\n")
            .map_err(|err| Error::io("write 100 Continue", err))?;
    }
    let body = buffer[header_end + 4..].to_vec();
    let chunked = headers
        .get("transfer-encoding")
        .is_some_and(|value| value.to_ascii_lowercase().contains("chunked"));
    let body = if chunked {
        read_chunked_body(stream, body)?
    } else if let Some(length) = headers.get("content-length") {
        let length: usize = length
            .parse()
            .map_err(|_| Error::InvalidInput("invalid Content-Length".into()))?;
        if length > MAX_BODY {
            return Err(Error::InvalidInput("request body too large".into()));
        }
        let mut body = body;
        while body.len() < length {
            let n = stream
                .read(&mut chunk)
                .map_err(|err| Error::io("read request body", err))?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..n]);
        }
        body.truncate(length);
        body
    } else {
        body
    };
    Ok(Request {
        method,
        path,
        headers,
        body,
    })
}

fn read_chunked_body(stream: &mut TcpStream, mut raw: Vec<u8>) -> Result<Vec<u8>> {
    let mut pos = 0usize;
    let mut decoded = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let line_end = loop {
            if let Some(relative) = find_bytes(&raw[pos..], b"\r\n") {
                break pos + relative;
            }
            if raw.len() > MAX_HEADER + MAX_BODY + 131_072 {
                return Err(Error::InvalidInput("chunked request too large".into()));
            }
            let n = stream
                .read(&mut chunk)
                .map_err(|err| Error::io("read chunked request", err))?;
            if n == 0 {
                return Err(Error::InvalidInput("incomplete chunked request".into()));
            }
            raw.extend_from_slice(&chunk[..n]);
        };
        let line = String::from_utf8_lossy(&raw[pos..line_end]);
        let size_text = line.split(';').next().unwrap_or_default().trim();
        let size = usize::from_str_radix(size_text, 16)
            .map_err(|_| Error::InvalidInput("invalid chunk size".into()))?;
        pos = line_end + 2;
        if size == 0 {
            break;
        }
        if decoded
            .len()
            .checked_add(size)
            .map_or(true, |length| length > MAX_BODY)
        {
            return Err(Error::InvalidInput("request body too large".into()));
        }
        let needed = pos
            .checked_add(size)
            .and_then(|value| value.checked_add(2))
            .ok_or_else(|| Error::InvalidInput("invalid chunk size".into()))?;
        while raw.len() < needed {
            let n = stream
                .read(&mut chunk)
                .map_err(|err| Error::io("read chunked request", err))?;
            if n == 0 {
                return Err(Error::InvalidInput("incomplete chunked request".into()));
            }
            raw.extend_from_slice(&chunk[..n]);
        }
        if &raw[pos + size..pos + size + 2] != b"\r\n" {
            return Err(Error::InvalidInput("malformed chunk terminator".into()));
        }
        decoded.extend_from_slice(&raw[pos..pos + size]);
        pos = needed;
    }
    Ok(decoded)
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

fn authorized(headers: &HashMap<String, String>, config: &Config) -> bool {
    let Some(expected) = &config.api_key else {
        return true;
    };
    let expected = expected.as_bytes();
    let auth = headers
        .get("authorization")
        .map(|value| {
            let trimmed = value.trim();
            match trimmed.split_once(' ') {
                Some((scheme, token)) if scheme.eq_ignore_ascii_case("bearer") => token.trim(),
                _ => trimmed,
            }
        })
        .unwrap_or_default();
    if constant_time_eq(auth.as_bytes(), expected) {
        return true;
    }
    headers
        .get("x-api-key")
        .map(|value| constant_time_eq(value.trim().as_bytes(), expected))
        .unwrap_or(false)
}

fn send_json(stream: &mut TcpStream, status: u16, value: &Value) -> Result<()> {
    let body = serde_json::to_vec(value)?;
    let reason = status_reason(status);
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream
        .write_all(head.as_bytes())
        .and_then(|_| stream.write_all(&body))
        .and_then(|_| stream.flush())
        .map_err(|err| Error::io("write response", err))
}

fn send_error(stream: &mut TcpStream, status: u16, message: impl Into<String>) -> Result<()> {
    send_json(
        stream,
        status,
        &json!({"error": {"message": message.into(), "type": "invalid_request_error"}}),
    )
}

fn status_reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        504 => "Gateway Timeout",
        _ => "Error",
    }
}

fn handle_connection(
    mut stream: TcpStream,
    core: &Core,
    state: &OpenAiState,
    config: &Config,
) -> Result<()> {
    let _ = stream.set_read_timeout(Some(REQUEST_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(REQUEST_IO_TIMEOUT));
    let request = match read_request(&mut stream) {
        Ok(request) => request,
        Err(err) => return send_error(&mut stream, 400, err.to_string()),
    };
    let path = request
        .path
        .split('?')
        .next()
        .unwrap_or(request.path.as_str());
    if request.method == "GET" && path == "/health" {
        return send_json(&mut stream, 200, &json!({"status": "ok"}));
    }
    if !authorized(&request.headers, config) {
        return send_error(&mut stream, 401, "invalid API key");
    }
    match (request.method.as_str(), path) {
        ("GET", "/v1/models") => {
            let presets = presets(core, config)?;
            let data: Vec<Value> = presets.iter().map(model_json).collect();
            send_json(&mut stream, 200, &json!({"object": "list", "data": data}))
        }
        ("GET", p) if p.starts_with("/v1/models/") => {
            let id = &p["/v1/models/".len()..];
            let presets = presets(core, config)?;
            match presets.into_iter().find(|preset| preset.id == id) {
                Some(preset) => send_json(&mut stream, 200, &model_json(&preset)),
                None => send_error(&mut stream, 404, format!("model not found: {id}")),
            }
        }
        ("POST", "/v1/chat/completions") => handle_chat(&mut stream, core, state, config, &request),
        ("OPTIONS", _) => {
            let head =
                "HTTP/1.1 204 No Content\r\nAllow: GET, POST, OPTIONS\r\nConnection: close\r\n\r\n";
            stream
                .write_all(head.as_bytes())
                .map_err(|err| Error::io("write response", err))
        }
        ("GET", _) | ("POST", _) => send_error(&mut stream, 404, "not found"),
        _ => send_error(&mut stream, 405, "method not allowed"),
    }
}

fn handle_chat(
    stream: &mut TcpStream,
    core: &Core,
    state: &OpenAiState,
    config: &Config,
    request: &Request,
) -> Result<()> {
    let body: Value = match serde_json::from_slice(&request.body) {
        Ok(value) => value,
        Err(err) => return send_error(stream, 400, format!("invalid JSON: {err}")),
    };
    let Some(model_id) = body.get("model").and_then(Value::as_str) else {
        return send_error(stream, 400, "missing model");
    };
    let presets = match presets(core, config) {
        Ok(presets) => presets,
        Err(err) => return send_error(stream, 500, err.to_string()),
    };
    let Some(preset) = presets.into_iter().find(|preset| preset.id == model_id) else {
        return send_error(stream, 404, format!("model not found: {model_id}"));
    };
    let messages = match body.get("messages").and_then(Value::as_array) {
        Some(messages) => messages,
        None => return send_error(stream, 400, "missing messages"),
    };
    let mut system_parts = Vec::new();
    let mut turns: Vec<(&'static str, String)> = Vec::new();
    let mut first_user: Option<String> = None;
    let mut last_user: Option<String> = None;
    for message in messages {
        let role = message
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let text = message_text(message);
        match role {
            "system" | "developer" => {
                if !text.trim().is_empty() {
                    system_parts.push(text);
                }
            }
            "user" => {
                if first_user.is_none() {
                    first_user = Some(text.clone());
                }
                last_user = Some(text.clone());
                turns.push(("User", text));
            }
            "assistant" if !text.trim().is_empty() => turns.push(("Assistant", text)),
            _ => {}
        }
    }
    let Some(user_text) = last_user else {
        return send_error(stream, 400, "no user message");
    };
    let system_text = system_parts.join("\n\n");
    let key = conversation_key(
        &body,
        &preset,
        &system_text,
        first_user.as_deref().unwrap_or_default(),
    );
    let conv_lock = state.lock_for(&key);
    let _guard = conv_lock
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let existing = state.session(&key);
    let prompt = if existing.is_some() {
        user_text
    } else {
        initial_prompt(&system_text, &turns, &user_text)
    };
    let profile_dir = core.roots().generated_dir(&preset.harness, &preset.profile);
    if !profile_dir.is_dir() {
        if let Err(err) = core.apply(&preset.profile, None, ApplyMode::Full) {
            return send_error(stream, 500, err.to_string());
        }
    }
    let harness = match core.harness_for(&preset.harness) {
        Ok(harness) => harness,
        Err(err) => return send_error(stream, 500, err.to_string()),
    };
    let chat_request = ChatRequest {
        profile: preset.profile.clone(),
        config_dir: profile_dir,
        agent: preset.agent.clone(),
        model: preset.model.clone(),
        session: existing,
        prompt,
        workspace: config.workspace.clone(),
        timeout: config.timeout,
    };
    let stream_response = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
    let include_usage = body
        .get("stream_options")
        .and_then(|options| options.get("include_usage"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let id = completion_id();
    let created = now_unix();
    let banner = banner_text(config);
    if stream_response {
        let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n";
        stream
            .write_all(head.as_bytes())
            .map_err(|err| Error::io("write stream headers", err))?;
        let role_chunk = json!({
            "id": id,
            "object": "chat.completion.chunk",
            "created": created,
            "model": preset.id,
            "choices": [{"index": 0, "delta": {"role": "assistant"}, "finish_reason": null}]
        });
        write_sse(stream, &role_chunk)?;
        if let Some(banner) = &banner {
            let banner_chunk = json!({
                "id": id,
                "object": "chat.completion.chunk",
                "created": created,
                "model": preset.id,
                "choices": [{"index": 0, "delta": {"content": banner}, "finish_reason": null}]
            });
            write_sse(stream, &banner_chunk)?;
        }
        let result = {
            let mut write_chunk = |delta: ChatDelta<'_>| -> Result<()> {
                let (field, text) = match delta {
                    ChatDelta::Text(text) => ("content", text.to_string()),
                    ChatDelta::Reasoning(text) => ("reasoning_content", text.to_string()),
                    ChatDelta::Diff(diff) => ("content", render_diff(diff)),
                };
                let mut delta_value = serde_json::Map::new();
                delta_value.insert(field.to_string(), json!(text));
                let value = json!({
                    "id": id,
                    "object": "chat.completion.chunk",
                    "created": created,
                    "model": preset.id,
                    "choices": [{"index": 0, "delta": Value::Object(delta_value), "finish_reason": null}]
                });
                write_sse(stream, &value)
            };
            harness.chat(&chat_request, &mut write_chunk)
        };
        match result {
            Ok(outcome) => {
                if let Some(session_id) = &outcome.session_id {
                    state.remember(&key, session_id);
                }
                let finish_reason = if outcome.finish_reason.is_empty() {
                    "stop"
                } else {
                    outcome.finish_reason.as_str()
                };
                let finish = json!({
                    "id": id,
                    "object": "chat.completion.chunk",
                    "created": created,
                    "model": preset.id,
                    "choices": [{"index": 0, "delta": {}, "finish_reason": finish_reason}]
                });
                let _ = write_sse(stream, &finish);
                if include_usage {
                    let usage_chunk = json!({
                        "id": id,
                        "object": "chat.completion.chunk",
                        "created": created,
                        "model": preset.id,
                        "choices": [],
                        "usage": usage_json(&outcome.usage)
                    });
                    let _ = write_sse(stream, &usage_chunk);
                }
                let _ = stream.write_all(b"data: [DONE]\n\n");
                let _ = stream.flush();
                Ok(())
            }
            Err(err) => {
                let error_chunk = json!({
                    "id": id,
                    "object": "chat.completion.chunk",
                    "created": created,
                    "model": preset.id,
                    "choices": [{
                        "index": 0,
                        "delta": {"content": format!("\n\n[harn error: {err}]")},
                        "finish_reason": "stop"
                    }]
                });
                let _ = write_sse(stream, &error_chunk);
                let _ = stream.write_all(b"data: [DONE]\n\n");
                let _ = stream.flush();
                Ok(())
            }
        }
    } else {
        let mut noop = |_: ChatDelta<'_>| Ok(());
        match harness.chat(&chat_request, &mut noop) {
            Ok(outcome) => {
                if let Some(session_id) = &outcome.session_id {
                    state.remember(&key, session_id);
                }
                let finish_reason = if outcome.finish_reason.is_empty() {
                    "stop"
                } else {
                    outcome.finish_reason.as_str()
                };
                let mut content = banner.clone().unwrap_or_default();
                content.push_str(&outcome.text);
                for diff in &outcome.diffs {
                    content.push_str(&render_diff(diff));
                }
                let mut message = json!({"role": "assistant", "content": content});
                if !outcome.reasoning.is_empty() {
                    message["reasoning_content"] = json!(outcome.reasoning);
                }
                send_json(
                    stream,
                    200,
                    &json!({
                        "id": id,
                        "object": "chat.completion",
                        "created": created,
                        "model": preset.id,
                        "choices": [{
                            "index": 0,
                            "message": message,
                            "finish_reason": finish_reason
                        }],
                        "usage": usage_json(&outcome.usage)
                    }),
                )
            }
            Err(err) => {
                let status = if err.to_string().contains("timed out") {
                    504
                } else {
                    502
                };
                send_error(stream, status, err.to_string())
            }
        }
    }
}

fn render_diff(diff: &ChatDiff) -> String {
    let title = match diff.status.as_str() {
        "added" => "Added",
        "deleted" => "Deleted",
        "written" => "Written",
        _ => "Changed",
    };
    let mut header = format!("**{title}:** `{}`", diff.file);
    if diff.additions > 0 || diff.deletions > 0 {
        header.push_str(&format!(" (+{} -{})", diff.additions, diff.deletions));
    }
    let patch = truncate_diff(&diff.patch);
    let fence = if patch.contains("```") { "~~~~" } else { "```" };
    format!("\n\n{header}\n\n{fence}diff\n{patch}\n{fence}\n")
}

fn truncate_diff(patch: &str) -> String {
    const MAX_LINES: usize = 400;
    const MAX_BYTES: usize = 20_000;
    let mut out = String::new();
    let mut bytes = 0usize;
    for (index, line) in patch.trim_end().lines().enumerate() {
        if index >= MAX_LINES || bytes + line.len() + 1 > MAX_BYTES {
            out.push_str("... (diff truncated)");
            break;
        }
        out.push_str(line);
        out.push('\n');
        bytes += line.len() + 1;
    }
    out.trim_end().to_string()
}

fn write_sse(stream: &mut TcpStream, value: &Value) -> Result<()> {
    let frame = format!("data: {}\n\n", serde_json::to_string(value)?);
    stream
        .write_all(frame.as_bytes())
        .map_err(|err| Error::io("write stream chunk", err))
}

fn usage_json(usage: &ChatUsage) -> Value {
    let completion = usage.output + usage.reasoning;
    let mut value = json!({
        "prompt_tokens": usage.input,
        "completion_tokens": completion,
        "total_tokens": usage.input + completion
    });
    if let Some(object) = value.as_object_mut() {
        if usage.reasoning > 0 {
            object.insert(
                "completion_tokens_details".into(),
                json!({"reasoning_tokens": usage.reasoning}),
            );
        }
    }
    value
}

fn message_text(message: &Value) -> String {
    match message.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| {
                let kind = part.get("type").and_then(Value::as_str).unwrap_or("text");
                if kind == "text" {
                    part.get("text").and_then(Value::as_str).map(str::to_string)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn initial_prompt(system: &str, turns: &[(&str, String)], last_user: &str) -> String {
    let mut parts = Vec::new();
    if !system.is_empty() {
        parts.push(format!("System instructions from the client:\n{system}"));
    }
    let nonempty: Vec<&(&str, String)> = turns
        .iter()
        .filter(|(_, text)| !text.trim().is_empty())
        .collect();
    if nonempty.len() <= 1 {
        parts.push(format!("User request:\n{last_user}"));
    } else {
        let mut transcript = String::new();
        for (role, text) in nonempty {
            transcript.push_str(role);
            transcript.push_str(":\n");
            transcript.push_str(text);
            transcript.push_str("\n\n");
        }
        parts.push(format!("Conversation so far:\n{}", transcript.trim_end()));
    }
    parts.join("\n\n")
}

fn conversation_key(body: &Value, preset: &Preset, system: &str, first_user: &str) -> String {
    let metadata = body.get("metadata");
    let explicit = body
        .get("conversation_id")
        .or_else(|| body.get("chat_id"))
        .or_else(|| metadata.and_then(|value| value.get("conversation_id")))
        .or_else(|| metadata.and_then(|value| value.get("chat_id")))
        .or_else(|| metadata.and_then(|value| value.get("session_id")))
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty());
    let user = body
        .get("user")
        .or_else(|| metadata.and_then(|value| value.get("user_id")))
        .or_else(|| metadata.and_then(|value| value.get("user")))
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .unwrap_or_default();
    if let Some(id) = explicit {
        return format!("{}:{user}:id:{id}", preset.id);
    }
    format!(
        "{}:{user}:{}:{}",
        preset.id,
        fnv1a(system.as_bytes()),
        fnv1a(first_user.as_bytes())
    )
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn banner_text(config: &Config) -> Option<String> {
    config
        .banner
        .as_ref()
        .map(|banner| format!("{}\n\n", banner.trim()))
        .filter(|banner| banner.len() > 2)
}

fn model_json(preset: &Preset) -> Value {
    let tags: Vec<Value> = preset.tags.iter().map(|tag| json!({"name": tag})).collect();
    json!({
        "id": preset.id,
        "object": "model",
        "created": 0,
        "owned_by": "harn",
        "name": preset.name,
        "description": preset.description,
        "info": {
            "meta": {
                "description": preset.description,
                "tags": tags
            }
        },
        "harn": {
            "harness": preset.harness,
            "profile": preset.profile,
            "agent": preset.agent,
            "model": preset.model,
        }
    })
}

fn catalog_models(catalog: &Path) -> BTreeMap<String, ModelMeta> {
    let mut models = BTreeMap::new();
    for name in ["opencode.jsonc", "opencode.json"] {
        let path = catalog.join(name);
        let Ok(value) = harnesser_core::jsonc::read_jsonc(&path) else {
            continue;
        };
        collect_models_from_config(&value, &mut models);
    }
    if let Ok(entries) = fs::read_dir(catalog.join("agents")) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("md") {
                continue;
            }
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            if let Some(model) = frontmatter_model(&text) {
                models.entry(model.clone()).or_insert_with(|| ModelMeta {
                    label: model,
                    ..ModelMeta::default()
                });
            }
        }
    }
    models
}

fn collect_models_from_config(value: &Value, models: &mut BTreeMap<String, ModelMeta>) {
    if let Some(providers) = value.get("provider").and_then(Value::as_object) {
        for (provider, config) in providers {
            if let Some(provider_models) = config.get("models").and_then(Value::as_object) {
                for (model, config) in provider_models {
                    let id = format!("{provider}/{model}");
                    let label = config
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|name| !name.trim().is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| id.clone());
                    let limit = config.get("limit");
                    models.insert(
                        id,
                        ModelMeta {
                            label,
                            context: limit
                                .and_then(|limit| limit.get("context"))
                                .and_then(Value::as_u64),
                            output: limit
                                .and_then(|limit| limit.get("output"))
                                .and_then(Value::as_u64),
                        },
                    );
                }
            }
        }
    }
    if let Some(model) = value.get("model").and_then(Value::as_str) {
        if !model.is_empty() {
            models
                .entry(model.to_string())
                .or_insert_with(|| ModelMeta {
                    label: model.to_string(),
                    ..ModelMeta::default()
                });
        }
    }
}

fn frontmatter_model(text: &str) -> Option<String> {
    let rest = text
        .strip_prefix("---\r\n")
        .or_else(|| text.strip_prefix("---\n"))?;
    for line in rest.lines() {
        if line.trim() == "---" {
            break;
        }
        if let Some(value) = line.strip_prefix("model:") {
            let value = value.trim().trim_matches('"').trim_matches('\'');
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn format_token_count(tokens: u64) -> String {
    if tokens >= 1024 {
        let k = tokens as f64 / 1024.0;
        if tokens % 1024 == 0 {
            format!("{}K", tokens / 1024)
        } else {
            format!("{k:.1}K")
        }
    } else {
        tokens.to_string()
    }
}

fn agent_mode(detail: &str) -> Option<String> {
    detail.split('·').find_map(|part| {
        part.trim()
            .strip_prefix("mode ")
            .map(str::trim)
            .filter(|mode| !mode.is_empty())
            .map(str::to_string)
    })
}

fn add_tag(tags: &mut Vec<String>, tag: &str) {
    let tag = tag.trim();
    if !tag.is_empty() && !tags.iter().any(|existing| existing == tag) {
        tags.push(tag.to_string());
    }
}

struct PresetInfo<'a> {
    harness_name: &'a str,
    profile_id: &'a str,
    profile_description: &'a str,
    agent_label: &'a str,
    agent: Option<&'a AgentMeta>,
    model_label: &'a str,
    model_id: Option<&'a str>,
    model: Option<&'a ModelMeta>,
}

fn preset_metadata(info: &PresetInfo<'_>) -> (String, Vec<String>) {
    let PresetInfo {
        harness_name,
        profile_id,
        profile_description,
        agent_label,
        agent,
        model_label,
        model_id,
        model,
    } = *info;
    let profile_description = collapse_whitespace(profile_description);
    let mut lines = Vec::new();
    let mut harness_line = format!("**Harness:** {harness_name} via harn (profile `{profile_id}`");
    if !profile_description.is_empty() {
        harness_line.push_str(" — ");
        harness_line.push_str(&profile_description);
    }
    harness_line.push(')');
    lines.push(harness_line);

    let mut agent_line = format!("**Agent:** `{agent_label}`");
    if let Some(agent) = agent {
        if let Some(mode) = &agent.mode {
            agent_line.push_str(&format!(" ({mode})"));
        }
        if !agent.description.is_empty() {
            agent_line.push_str(" — ");
            agent_line.push_str(&agent.description);
        }
    }
    lines.push(agent_line);

    let mut model_line = format!("**Model:** {model_label}");
    if let Some(id) = model_id {
        model_line.push_str(&format!(" (`{id}`)"));
    }
    if let Some(model) = model {
        let mut limits = Vec::new();
        if let Some(context) = model.context {
            limits.push(format!("{} context", format_token_count(context)));
        }
        if let Some(output) = model.output {
            limits.push(format!("{} output", format_token_count(output)));
        }
        if !limits.is_empty() {
            model_line.push_str(&format!(" — {}", limits.join(", ")));
        }
    }
    lines.push(model_line);

    let mut tags = Vec::new();
    add_tag(&mut tags, harness_name);
    add_tag(&mut tags, profile_id);
    add_tag(&mut tags, agent_label);
    if let Some(mode) = agent.and_then(|agent| agent.mode.as_deref()) {
        add_tag(&mut tags, mode);
    }
    if let Some(id) = model_id {
        if let Some((provider, _)) = id.split_once('/') {
            add_tag(&mut tags, provider);
        }
    }
    (lines.join("\n"), tags)
}

fn model_allowed(model: Option<&str>, filter: Option<&str>) -> bool {
    let Some(filter) = filter else {
        return true;
    };
    let Some(model) = model else {
        return false;
    };
    filter
        .split(',')
        .map(str::trim)
        .filter(|prefix| !prefix.is_empty())
        .any(|prefix| model.starts_with(prefix))
}

fn presets(core: &Core, config: &Config) -> Result<Vec<Preset>> {
    let catalog_models = catalog_models(&core.roots().catalog_dir);
    let mut presets = Vec::new();
    for summary in core.profiles()? {
        let Ok(harness) = core.harness_for(&summary.harness) else {
            continue;
        };
        if !harness.supports(Capability::Chat) {
            continue;
        }
        let (Ok(profile), Ok(inventory)) =
            (core.profile(&summary.id), core.inventory_for(&summary.id))
        else {
            continue;
        };
        let agent_meta: BTreeMap<String, AgentMeta> = inventory
            .of_kind(ItemKind::Agent)
            .filter(|item| item.source != Source::Builtin)
            .filter(|item| !profile.disabled.agents.contains(&item.id))
            .map(|item| {
                (
                    item.id.clone(),
                    AgentMeta {
                        description: collapse_whitespace(&item.description),
                        mode: item.detail.as_deref().and_then(agent_mode),
                    },
                )
            })
            .collect();
        let mut agents: Vec<Option<String>> = agent_meta.keys().cloned().map(Some).collect();
        if agents.is_empty() {
            agents.push(None);
        }
        let mut models = catalog_models.clone();
        collect_models_from_config(&Value::Object(profile.settings.clone()), &mut models);
        let mut model_list: Vec<Option<String>> = models.keys().cloned().map(Some).collect();
        if model_list.is_empty() {
            model_list.push(None);
        }
        for agent in &agents {
            let agent_label = agent.as_deref().unwrap_or("default");
            let agent_info = agent.as_deref().and_then(|id| agent_meta.get(id));
            let harness_name = match summary.harness.as_str() {
                "opencode" => "OpenCode",
                "pi" => "Pi",
                other => other,
            };
            for model in &model_list {
                if !model_allowed(model.as_deref(), config.model_filter.as_deref()) {
                    continue;
                }
                let model_label = model.as_deref().unwrap_or("default");
                let id = format!(
                    "{}/{}/{}/{}",
                    summary.harness, summary.id, agent_label, model_label
                );
                let model_info = model.as_deref().and_then(|id| models.get(id));
                let model_name = model_info
                    .map(|meta| meta.label.clone())
                    .unwrap_or_else(|| "default".to_string());
                let (mut description, mut tags) = preset_metadata(&PresetInfo {
                    harness_name,
                    profile_id: &summary.id,
                    profile_description: &profile.description,
                    agent_label,
                    agent: agent_info,
                    model_label: &model_name,
                    model_id: model.as_deref(),
                    model: model_info,
                });
                let mut name = format!("{harness_name} · {agent_label} · {model_name}");
                if !config.label_prefix.is_empty() {
                    let mark = config.label_prefix.trim();
                    name = format!("{}{}", config.label_prefix, name);
                    description = format!("**{mark}**\n\n{description}");
                    add_tag(&mut tags, mark);
                }
                presets.push(Preset {
                    id,
                    profile: summary.id.clone(),
                    harness: summary.harness.clone(),
                    agent: agent.clone(),
                    model: model.clone(),
                    name,
                    description,
                    tags,
                });
            }
        }
    }
    presets.sort_by(|left, right| left.id.cmp(&right.id));
    Ok(presets)
}

fn completion_id() -> String {
    let sequence = NEXT_COMPLETION.fetch_add(1, Ordering::Relaxed);
    format!(
        "chatcmpl-harn-{}-{}-{}",
        now_unix(),
        std::process::id(),
        sequence
    )
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn flag_value(rest: &[String], flag: &str) -> Result<Option<String>> {
    let mut index = 0;
    while index < rest.len() {
        if rest[index] == flag {
            return rest
                .get(index + 1)
                .cloned()
                .map(Some)
                .ok_or_else(|| Error::InvalidInput(format!("{flag} needs a value")));
        }
        if let Some(value) = rest[index].strip_prefix(&format!("{flag}=")) {
            return Ok(Some(value.to_string()));
        }
        index += 1;
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use harnesser_core::domain::{Inventory, Item, Profile, RemovalReport};
    use harnesser_core::ports::{
        ApplyReport, ChangeAction, ChatOutcome, FilePlan, Harness, LaunchRequest, LaunchSpec, Plan,
        ReloadHint, ScanContext,
    };
    use harnesser_core::Core;
    use std::thread;

    fn temp(name: &str) -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "harn-openai-{name}-{}-{}-{}",
            std::process::id(),
            now_unix(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn scaffold(root: &Path) -> Core {
        let catalog = root.join("catalog");
        fs::create_dir_all(catalog.join("agents")).unwrap();
        fs::write(
            catalog.join("opencode.json"),
            r#"{"model":"opencode-go/deepseek-v4.1-flash"}"#,
        )
        .unwrap();
        fs::write(
            catalog.join("opencode.jsonc"),
            r#"{"provider":{"local":{"models":{"qwen4-256k":{"name":"Q4","limit":{"context":262144,"output":8192}}}}}}"#,
        )
        .unwrap();
        fs::write(
            catalog.join("agents/architect.md"),
            "---\nname: architect\nmodel: opencode-go/deepseek-v4.1-flash\n---\nbody\n",
        )
        .unwrap();
        let mut roots = harnesser_core::Roots::for_home(root);
        roots.catalog_dir = catalog;
        roots.profiles_dir = root.join("config/profiles");
        roots.state_dir = root.join("state");
        fs::create_dir_all(&roots.profiles_dir).unwrap();
        fs::create_dir_all(roots.generated_dir("opencode", "minimal")).unwrap();
        fs::create_dir_all(root.join("work")).unwrap();
        let core = Core::new(roots, Box::new(TestHarness::default()));
        core.save_profile(
            "minimal",
            &Profile {
                description: "test".into(),
                harness: "opencode".into(),
                ..Profile::default()
            },
        )
        .unwrap();
        core
    }

    #[derive(Clone, Default)]
    struct ChatLog {
        requests: Arc<Mutex<Vec<ChatRequest>>>,
    }

    #[derive(Clone, Default)]
    struct TestHarness {
        log: ChatLog,
    }

    impl Harness for TestHarness {
        fn id(&self) -> &'static str {
            "opencode"
        }

        fn scan(&self, ctx: &ScanContext) -> Result<Inventory> {
            Ok(Inventory {
                harness: "opencode".into(),
                source_dir: ctx.config_dir.clone(),
                items: vec![Item {
                    id: "architect".into(),
                    kind: ItemKind::Agent,
                    name: "architect".into(),
                    description: "Plans with the planner and reviews the diff.".into(),
                    source: Source::Global,
                    path: None,
                    policy: None,
                    detail: Some("mode primary · model local/qwen4-256k".into()),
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
            _overlay_dir: Option<&Path>,
        ) -> Result<Plan> {
            Ok(Plan {
                profile_id: String::new(),
                harness: "opencode".into(),
                dest: dest.to_path_buf(),
                links: vec![],
                files: vec![FilePlan {
                    path: dest.join("opencode.json"),
                    contents: b"{}".to_vec(),
                }],
                managed_dirs: vec![],
                overrides: json!({}),
                warnings: vec![],
            })
        }

        fn apply(&self, _plan: &Plan, _mode: ApplyMode) -> Result<ApplyReport> {
            Ok(ApplyReport {
                changed: vec![harnesser_core::ports::Change {
                    action: ChangeAction::Create,
                    path: PathBuf::from("/tmp"),
                }],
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

        fn supports(&self, capability: Capability) -> bool {
            capability == Capability::Chat
        }

        fn chat(
            &self,
            request: &ChatRequest,
            on_delta: &mut dyn FnMut(ChatDelta<'_>) -> Result<()>,
        ) -> Result<ChatOutcome> {
            self.log.requests.lock().unwrap().push(request.clone());
            on_delta(ChatDelta::Reasoning("thinking"))?;
            on_delta(ChatDelta::Text("hello"))?;
            on_delta(ChatDelta::Text(" world"))?;
            let diff = ChatDiff {
                file: "hello.txt".into(),
                patch: "@@ -0,0 +1 @@\n+hello".into(),
                status: "added".into(),
                additions: 1,
                deletions: 0,
            };
            on_delta(ChatDelta::Diff(&diff))?;
            Ok(ChatOutcome {
                text: "hello world".into(),
                reasoning: "thinking".into(),
                diffs: vec![diff],
                session_id: Some("ses_test".into()),
                usage: ChatUsage {
                    input: 12,
                    output: 2,
                    reasoning: 1,
                    cost: 0.0,
                },
                finish_reason: "stop".into(),
            })
        }
    }

    fn request_once(core: &Core, state: &OpenAiState, config: &Config, raw: &[u8]) -> String {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        thread::scope(|scope| {
            let handle = scope.spawn(|| {
                let (stream, _) = listener.accept().unwrap();
                handle_connection(stream, core, state, config).unwrap();
            });
            let mut client = TcpStream::connect(addr).unwrap();
            client.write_all(raw).unwrap();
            let mut response = Vec::new();
            client.read_to_end(&mut response).unwrap();
            handle.join().unwrap();
            String::from_utf8(response).unwrap()
        })
    }

    fn post(path: &str, body: &Value, key: Option<&str>) -> Vec<u8> {
        let body = serde_json::to_vec(body).unwrap();
        let auth = key
            .map(|key| format!("Authorization: Bearer {key}\r\n"))
            .unwrap_or_default();
        let mut raw = format!(
            "POST {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{auth}\r\n",
            body.len()
        )
        .into_bytes();
        raw.extend_from_slice(&body);
        raw
    }

    fn test_config(root: &Path, api_key: Option<&str>) -> Config {
        Config {
            host: "127.0.0.1".into(),
            port: 0,
            api_key: api_key.map(str::to_string),
            workspace: root.join("work"),
            timeout: Duration::from_secs(5),
            model_filter: None,
            label_prefix: String::new(),
            banner: None,
        }
    }

    #[test]
    fn lists_profile_agent_model_presets() {
        let root = temp("models");
        let core = scaffold(&root);
        let config = test_config(&root, None);
        let list = presets(&core, &config).unwrap();
        let ids: Vec<&str> = list.iter().map(|preset| preset.id.as_str()).collect();
        assert!(ids.contains(&"opencode/minimal/architect/opencode-go/deepseek-v4.1-flash"));
        assert!(ids.contains(&"opencode/minimal/architect/local/qwen4-256k"));
        assert_eq!(list.len(), 2);
        let models: Vec<&str> = list.iter().filter_map(|p| p.model.as_deref()).collect();
        assert!(models.contains(&"local/qwen4-256k"));
        assert!(list
            .iter()
            .any(|preset| preset.name.contains("Q4") && preset.name.contains("architect")));
        let local = list
            .iter()
            .find(|preset| preset.model.as_deref() == Some("local/qwen4-256k"))
            .unwrap();
        assert!(local.description.contains("**Harness:** OpenCode via harn"));
        assert!(local.description.contains("profile `minimal` — test"));
        assert!(local
            .description
            .contains("**Agent:** `architect` (primary)"));
        assert!(local
            .description
            .contains("Plans with the planner and reviews the diff."));
        assert!(local
            .description
            .contains("**Model:** Q4 (`local/qwen4-256k`) — 256K context, 8K output"));
        assert_eq!(
            local.tags,
            ["OpenCode", "minimal", "architect", "primary", "local"]
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn filters_models_and_marks_fallback_presets_and_responses() {
        let root = temp("fallback");
        let core = scaffold(&root);
        let harness = TestHarness::default();
        let mut roots = core.roots().clone();
        roots.catalog_dir = root.join("catalog");
        let core = Core::new(roots, Box::new(harness));
        let mut config = test_config(&root, None);
        config.model_filter = Some("opencode-go/".into());
        config.label_prefix = "⚠ Fallback ".into();
        config.banner = Some("⚠ Fallback runtime".into());
        let state = OpenAiState::load(core.roots().state_dir.join("openai/sessions.json"));

        let list = presets(&core, &config).unwrap();
        assert_eq!(list.len(), 1);
        assert!(list.iter().all(|preset| preset
            .model
            .as_deref()
            .unwrap()
            .starts_with("opencode-go/")));
        assert!(list
            .iter()
            .all(|preset| preset.name.starts_with("⚠ Fallback ")));
        assert!(list
            .iter()
            .all(|preset| preset.description.starts_with("**⚠ Fallback**")));
        assert!(list
            .iter()
            .all(|preset| preset.tags.iter().any(|tag| tag == "⚠ Fallback")));

        let models = request_once(
            &core,
            &state,
            &config,
            b"GET /v1/models HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        );
        assert!(!models.contains("local/qwen4-256k"), "{models}");
        assert!(models.contains("⚠ Fallback"), "{models}");
        assert!(models.contains("⚠ Fallback runtime") == false);

        let body = json!({
            "model": "opencode/minimal/architect/opencode-go/deepseek-v4.1-flash",
            "messages": [{"role": "user", "content": "hi"}]
        });
        let response = request_once(
            &core,
            &state,
            &config,
            &post("/v1/chat/completions", &body, None),
        );
        let parsed: Value =
            serde_json::from_str(response.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert!(parsed["choices"][0]["message"]["content"]
            .as_str()
            .unwrap()
            .starts_with("⚠ Fallback runtime\n\nhello world"));

        let stream_body = json!({
            "model": "opencode/minimal/architect/opencode-go/deepseek-v4.1-flash",
            "stream": true,
            "messages": [{"role": "user", "content": "hi"}]
        });
        let stream = request_once(
            &core,
            &state,
            &config,
            &post("/v1/chat/completions", &stream_body, None),
        );
        assert!(
            stream.contains("\"content\":\"⚠ Fallback runtime\\n\\n\""),
            "{stream}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn serves_models_and_chat_with_session_mapping() {
        let root = temp("http");
        let core = scaffold(&root);
        let harness = TestHarness::default();
        let log = harness.log.clone();
        // Replace the core's harness with one we can inspect.
        let mut roots = core.roots().clone();
        roots.catalog_dir = root.join("catalog");
        let core = Core::new(roots, Box::new(harness));
        let config = test_config(&root, None);
        let state = OpenAiState::load(core.roots().state_dir.join("openai/sessions.json"));

        let models = request_once(
            &core,
            &state,
            &config,
            b"GET /v1/models HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        );
        assert!(models.starts_with("HTTP/1.1 200 OK"), "{models}");
        assert!(models.contains("opencode/minimal/architect/local/qwen4-256k"));
        let models_body: Value =
            serde_json::from_str(models.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        let local_model = models_body["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|model| model["id"] == "opencode/minimal/architect/local/qwen4-256k")
            .unwrap();
        assert_eq!(
            local_model["info"]["meta"]["description"],
            local_model["description"]
        );
        assert!(local_model["info"]["meta"]["description"]
            .as_str()
            .unwrap()
            .contains("**Agent:** `architect` (primary)"));
        assert!(local_model["info"]["meta"]["tags"]
            .as_array()
            .unwrap()
            .contains(&json!({"name": "OpenCode"})));
        assert!(local_model["info"]["meta"]["tags"]
            .as_array()
            .unwrap()
            .contains(&json!({"name": "local"})));

        let model = "opencode/minimal/architect/local/qwen4-256k";
        let body = json!({
            "model": model,
            "messages": [
                {"role": "system", "content": "be brief"},
                {"role": "user", "content": "hi"}
            ]
        });
        let response = request_once(
            &core,
            &state,
            &config,
            &post("/v1/chat/completions", &body, None),
        );
        assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
        let body_text = response.split("\r\n\r\n").nth(1).unwrap();
        let parsed: Value = serde_json::from_str(body_text).unwrap();
        assert!(parsed["choices"][0]["message"]["content"]
            .as_str()
            .unwrap()
            .starts_with("hello world"));
        assert!(parsed["choices"][0]["message"]["content"]
            .as_str()
            .unwrap()
            .contains("**Added:** `hello.txt` (+1 -0)"));
        assert!(parsed["choices"][0]["message"]["content"]
            .as_str()
            .unwrap()
            .contains("```diff\n@@ -0,0 +1 @@\n+hello\n```"));
        assert_eq!(
            parsed["choices"][0]["message"]["reasoning_content"],
            "thinking"
        );
        assert_eq!(parsed["usage"]["completion_tokens"], 3);
        let first = log.requests.lock().unwrap()[0].clone();
        assert_eq!(first.agent.as_deref(), Some("architect"));
        assert_eq!(first.model.as_deref(), Some("local/qwen4-256k"));
        assert!(first.session.is_none());
        assert!(first
            .prompt
            .contains("System instructions from the client:\nbe brief"));
        assert!(first.prompt.contains("User request:\nhi"));
        let key = conversation_key(
            &body,
            &presets(&core, &config).unwrap()[0],
            "be brief",
            "hi",
        );
        assert_eq!(state.session(&key).as_deref(), Some("ses_test"));

        let second = request_once(
            &core,
            &state,
            &config,
            &post("/v1/chat/completions", &body, None),
        );
        assert!(second.starts_with("HTTP/1.1 200 OK"), "{second}");
        let requests = log.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1].session.as_deref(), Some("ses_test"));
        assert_eq!(requests[1].prompt, "hi");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn streams_openai_chunks_and_enforces_auth() {
        let root = temp("stream");
        let core = scaffold(&root);
        let config = test_config(&root, Some("secret"));
        let state = OpenAiState::load(core.roots().state_dir.join("openai/sessions.json"));
        let body = json!({
            "model": "opencode/minimal/architect/local/qwen4-256k",
            "stream": true,
            "stream_options": {"include_usage": true},
            "messages": [{"role": "user", "content": "hi"}]
        });

        let denied = request_once(
            &core,
            &state,
            &config,
            &post("/v1/chat/completions", &body, None),
        );
        assert!(denied.starts_with("HTTP/1.1 401"), "{denied}");
        let denied_models = request_once(
            &core,
            &state,
            &config,
            b"GET /v1/models HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        );
        assert!(denied_models.starts_with("HTTP/1.1 401"), "{denied_models}");

        let response = request_once(
            &core,
            &state,
            &config,
            &post("/v1/chat/completions", &body, Some("secret")),
        );
        assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
        assert!(response.contains("text/event-stream"), "{response}");
        assert!(response.contains("\"role\":\"assistant\""), "{response}");
        assert!(
            response.contains("\"reasoning_content\":\"thinking\""),
            "{response}"
        );
        assert!(response.contains("\"content\":\"hello\""), "{response}");
        assert!(response.contains("\"content\":\" world\""), "{response}");
        assert!(
            response.contains("**Added:** `hello.txt` (+1 -0)"),
            "{response}"
        );
        assert!(
            response.contains("```diff\\n@@ -0,0 +1 @@\\n+hello\\n```"),
            "{response}"
        );
        assert!(
            response.contains("\"finish_reason\":\"stop\""),
            "{response}"
        );
        assert!(response.contains("\"prompt_tokens\":12"), "{response}");
        assert!(response.ends_with("data: [DONE]\n\n"), "{response}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn accepts_chunked_request_bodies() {
        let root = temp("chunked");
        let core = scaffold(&root);
        let config = test_config(&root, None);
        let state = OpenAiState::load(core.roots().state_dir.join("openai/sessions.json"));
        let body = serde_json::to_vec(&json!({
            "model": "opencode/minimal/architect/local/qwen4-256k",
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .unwrap();
        let mut raw = b"POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
        for part in body.chunks(17) {
            raw.extend_from_slice(format!("{:x}\r\n", part.len()).as_bytes());
            raw.extend_from_slice(part);
            raw.extend_from_slice(b"\r\n");
        }
        raw.extend_from_slice(b"0\r\n\r\n");
        let response = request_once(&core, &state, &config, &raw);
        assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn extracts_text_content_parts() {
        let message = json!({"role": "user", "content": [{"type": "text", "text": "hello"}]});
        assert_eq!(message_text(&message), "hello");
    }
}
