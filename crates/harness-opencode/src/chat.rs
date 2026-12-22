//! Chat through OpenCode's server API.
//!
//! The server exposes session prompts asynchronously and streams token and
//! reasoning deltas on `/api/event`. That gives the gateway live generation
//! (including thinking) instead of waiting for the CLI's final text event.
//! On the server harness the already-running `opencode serve` is used; when
//! no server is configured locally, a private loopback server is started for
//! the turn and stopped afterwards.

use harnesser_core::ports::{ChatDelta, ChatDiff, ChatOutcome, ChatRequest, ChatUsage};
use harnesser_core::{Error, Result};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::env;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const DEFAULT_SERVER_URL: &str = "http://127.0.0.1:4096";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const STARTUP_TIMEOUT: Duration = Duration::from_secs(20);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_RESPONSE: usize = 8 * 1024 * 1024;

static NEXT_TOKEN: AtomicU64 = AtomicU64::new(0);

pub fn run(
    request: &ChatRequest,
    on_delta: &mut dyn FnMut(ChatDelta<'_>) -> Result<()>,
) -> Result<ChatOutcome> {
    let deadline = Instant::now() + request.timeout;
    if let Some(endpoint) = configured_endpoint()? {
        return run_against(&endpoint, request, deadline, on_delta);
    }
    let (endpoint, _server) = spawn_private_server(request, deadline)?;
    run_against(&endpoint, request, deadline, on_delta)
}

fn configured_endpoint() -> Result<Option<Endpoint>> {
    let url = env::var("HARNESSER_OPENCODE_SERVER_URL")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            env::var("OPENCODE_SERVER_URL")
                .ok()
                .filter(|value| !value.trim().is_empty())
        });
    let password = env::var("OPENCODE_SERVER_PASSWORD").unwrap_or_default();
    if let Some(url) = url {
        return Ok(Some(Endpoint::parse(&url, &password)?));
    }
    if !password.is_empty() {
        return Ok(Some(Endpoint::parse(DEFAULT_SERVER_URL, &password)?));
    }
    Ok(None)
}

#[derive(Clone, Debug)]
struct Endpoint {
    host: String,
    port: u16,
    auth: Option<String>,
}

impl Endpoint {
    fn parse(url: &str, password: &str) -> Result<Self> {
        let rest = url.trim().strip_prefix("http://").ok_or_else(|| {
            Error::InvalidInput(format!("unsupported OpenCode server URL: {url}"))
        })?;
        let authority = rest.split('/').next().unwrap_or(rest);
        let (host, port) = if let Some(after_bracket) = authority.strip_prefix('[') {
            let (host, rest) = after_bracket.split_once(']').ok_or_else(|| {
                Error::InvalidInput(format!("invalid OpenCode server URL: {url}"))
            })?;
            let port = match rest.strip_prefix(':') {
                Some(port) => port.parse().map_err(|_| {
                    Error::InvalidInput(format!("invalid OpenCode server URL: {url}"))
                })?,
                None => 80,
            };
            (host.to_string(), port)
        } else if let Some((host, port)) = authority.rsplit_once(':') {
            let port = port
                .parse()
                .map_err(|_| Error::InvalidInput(format!("invalid OpenCode server URL: {url}")))?;
            (host.to_string(), port)
        } else {
            (authority.to_string(), 80)
        };
        if host.is_empty() {
            return Err(Error::InvalidInput(format!(
                "invalid OpenCode server URL: {url}"
            )));
        }
        let auth = if password.is_empty() {
            None
        } else {
            Some(format!(
                "Basic {}",
                base64_encode(format!("opencode:{password}").as_bytes())
            ))
        };
        Ok(Self { host, port, auth })
    }

    fn host_header(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    fn connect(&self, timeout: Duration) -> Result<TcpStream> {
        let addresses = (self.host.as_str(), self.port)
            .to_socket_addrs()
            .map_err(|err| Error::io(format!("resolve {}", self.host_header()), err))?;
        let mut last_error = None;
        for address in addresses {
            match TcpStream::connect_timeout(&address, timeout) {
                Ok(stream) => return Ok(stream),
                Err(err) => last_error = Some(err),
            }
        }
        Err(Error::io(
            format!("connect {}", self.host_header()),
            last_error.unwrap_or_else(|| std::io::Error::other("no address")),
        ))
    }

    fn send_request(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        timeout: Duration,
        accept: &str,
        keep_alive: bool,
    ) -> Result<TcpStream> {
        let mut stream = self.connect(timeout.min(CONNECT_TIMEOUT))?;
        stream
            .set_read_timeout(Some(timeout))
            .map_err(|err| Error::io("set OpenCode read timeout", err))?;
        stream
            .set_write_timeout(Some(timeout))
            .map_err(|err| Error::io("set OpenCode write timeout", err))?;
        let payload = body
            .map(serde_json::to_vec)
            .transpose()?
            .unwrap_or_default();
        let mut head = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nAccept: {accept}\r\n",
            self.host_header()
        );
        if let Some(auth) = &self.auth {
            head.push_str(&format!("Authorization: {auth}\r\n"));
        }
        if body.is_some() || !payload.is_empty() {
            head.push_str("Content-Type: application/json\r\n");
        }
        if !keep_alive {
            head.push_str(&format!(
                "Content-Length: {}\r\nConnection: close\r\n\r\n",
                payload.len()
            ));
        } else {
            head.push_str(&format!("Content-Length: {}\r\n\r\n", payload.len()));
        }
        stream
            .write_all(head.as_bytes())
            .and_then(|_| stream.write_all(&payload))
            .and_then(|_| stream.flush())
            .map_err(|err| Error::io(format!("write OpenCode {method} {path}"), err))?;
        Ok(stream)
    }

    fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        deadline: Instant,
    ) -> Result<(u16, Vec<u8>)> {
        let timeout = remaining(deadline).map_err(|_| turn_timeout())?;
        let stream = self.send_request(
            method,
            path,
            body,
            timeout.min(REQUEST_TIMEOUT),
            "application/json",
            false,
        )?;
        read_http_response(stream)
    }

    fn open_events(&self, deadline: Instant) -> Result<SseStream> {
        let timeout = remaining(deadline).map_err(|_| turn_timeout())?;
        let stream = self.send_request(
            "GET",
            "/api/event",
            None,
            timeout.min(REQUEST_TIMEOUT),
            "text/event-stream",
            true,
        )?;
        let mut reader = BufReader::new(stream);
        let status = read_status_line(&mut reader)?;
        let _headers = read_headers(&mut reader)?;
        if status != 200 {
            let mut body = String::new();
            let _ = reader.read_to_string(&mut body);
            return Err(Error::InvalidInput(format!(
                "opencode event stream failed (HTTP {status}): {}",
                truncate(body.trim(), 1000)
            )));
        }
        Ok(SseStream { reader })
    }
}

fn run_against(
    endpoint: &Endpoint,
    request: &ChatRequest,
    deadline: Instant,
    on_delta: &mut dyn FnMut(ChatDelta<'_>) -> Result<()>,
) -> Result<ChatOutcome> {
    let workspace =
        std::fs::canonicalize(&request.workspace).unwrap_or_else(|_| request.workspace.clone());
    let mut body = json!({"location": {"directory": workspace.display().to_string()}});
    if let Some(session) = &request.session {
        body["id"] = json!(session);
    } else {
        body["title"] = json!(session_title(&request.prompt));
    }
    if let Some(agent) = &request.agent {
        body["agent"] = json!(agent);
    }
    if let Some(model) = &request.model {
        body["model"] = parse_model(model)?;
    }
    let (status, bytes) = endpoint.request("POST", "/api/session", Some(&body), deadline)?;
    if status != 200 {
        return Err(http_error("create session", status, &bytes));
    }
    let created: Value = serde_json::from_slice(&bytes)?;
    let session_id = created
        .pointer("/data/id")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::InvalidInput("opencode session response has no id".into()))?
        .to_string();

    let pending_forms = pending_forms(endpoint, &session_id, deadline)?;
    let mut sse = endpoint.open_events(deadline)?;
    sse.wait_connected(deadline)?;

    if let Some(form) = pending_forms.first() {
        reply_to_form(endpoint, &session_id, form, &request.prompt, deadline)?;
    } else {
        let prompt_path = format!("/api/session/{session_id}/prompt");
        let (status, bytes) = endpoint.request(
            "POST",
            &prompt_path,
            Some(&json!({"text": request.prompt})),
            deadline,
        )?;
        if status != 200 {
            return Err(http_error("send prompt", status, &bytes));
        }
    }

    let mut state = TurnState::new(session_id.clone(), workspace.clone());
    let mut failure: Option<Error> = None;
    loop {
        let event = match sse.next_event(deadline) {
            Ok(Some(event)) => event,
            Ok(None) => {
                failure = Some(Error::InvalidInput(
                    "opencode event stream closed before the turn finished".into(),
                ));
                break;
            }
            Err(err) => {
                failure = Some(err);
                break;
            }
        };
        match state.handle_event(&event, on_delta) {
            Ok(TurnProgress::Continue) => {}
            Ok(TurnProgress::Finished) | Ok(TurnProgress::Question) => break,
            Ok(TurnProgress::Failed(err)) => {
                failure = Some(err);
                break;
            }
            Err(err) => {
                failure = Some(err);
                break;
            }
        }
    }
    if let Some(err) = failure {
        let interrupt = format!("/api/session/{session_id}/interrupt");
        let _ = endpoint.request(
            "POST",
            &interrupt,
            Some(&json!({})),
            Instant::now() + Duration::from_secs(2),
        );
        return Err(err);
    }
    Ok(state.into_outcome())
}

fn pending_forms(endpoint: &Endpoint, session_id: &str, deadline: Instant) -> Result<Vec<Value>> {
    let path = format!("/api/session/{session_id}/form");
    let (status, bytes) = endpoint.request("GET", &path, None, deadline)?;
    if status != 200 {
        return Err(http_error("list forms", status, &bytes));
    }
    let value: Value = serde_json::from_slice(&bytes)?;
    Ok(value
        .get("data")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default())
}

fn reply_to_form(
    endpoint: &Endpoint,
    session_id: &str,
    form: &Value,
    text: &str,
    deadline: Instant,
) -> Result<()> {
    let form_id = form
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::InvalidInput("opencode form has no id".into()))?;
    let answer = form_answer(form, text)?;
    let path = format!("/api/session/{session_id}/form/{form_id}/reply");
    let (status, bytes) =
        endpoint.request("POST", &path, Some(&json!({"answer": answer})), deadline)?;
    if !(200..300).contains(&status) {
        return Err(http_error("reply to question", status, &bytes));
    }
    Ok(())
}

fn form_answer(form: &Value, text: &str) -> Result<Value> {
    let fields = form
        .get("fields")
        .and_then(Value::as_array)
        .filter(|fields| !fields.is_empty())
        .ok_or_else(|| Error::InvalidInput("opencode form has no fields".into()))?;
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let mut answer = serde_json::Map::new();
    for (index, field) in fields.iter().enumerate() {
        let key = field
            .get("key")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::InvalidInput("opencode form field has no key".into()))?;
        let value_text = if fields.len() > 1 && lines.len() == fields.len() {
            lines[index]
        } else {
            text
        };
        answer.insert(key.to_string(), form_value(field, value_text));
    }
    Ok(Value::Object(answer))
}

fn form_value(field: &Value, text: &str) -> Value {
    let trimmed = text.trim();
    match field
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("string")
    {
        "boolean" => match trimmed.to_ascii_lowercase().as_str() {
            "true" | "yes" | "y" | "1" => json!(true),
            "false" | "no" | "n" | "0" => json!(false),
            _ => json!(text),
        },
        "number" => trimmed
            .parse::<f64>()
            .map(|number| json!(number))
            .unwrap_or_else(|_| json!(text)),
        "integer" => trimmed
            .parse::<i64>()
            .map(|number| json!(number))
            .unwrap_or_else(|_| json!(text)),
        "multiselect" => {
            let values: Vec<Value> = text
                .split(',')
                .map(str::trim)
                .filter(|part| !part.is_empty())
                .map(|part| json!(part))
                .collect();
            json!(values)
        }
        _ => json!(text),
    }
}

fn format_form_question(form: &Value) -> String {
    let fields = form
        .get("fields")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut lines = Vec::new();
    if fields.len() > 1 {
        lines.push(
            "I need your input to continue (answer each question on its own line):".to_string(),
        );
    } else {
        lines.push("I need your input to continue:".to_string());
    }
    for field in &fields {
        lines.push(String::new());
        let title = field
            .get("title")
            .and_then(Value::as_str)
            .or_else(|| field.get("key").and_then(Value::as_str))
            .unwrap_or("Question");
        let mut line = format!("**{title}**");
        if let Some(description) = field
            .get("description")
            .and_then(Value::as_str)
            .filter(|description| !description.trim().is_empty())
        {
            line.push_str(" — ");
            line.push_str(description.trim());
        }
        lines.push(line);
        if let Some(options) = field.get("options").and_then(Value::as_array) {
            for option in options {
                let label = option
                    .get("label")
                    .and_then(Value::as_str)
                    .or_else(|| option.get("value").and_then(Value::as_str))
                    .unwrap_or_default();
                if label.is_empty() {
                    continue;
                }
                let mut bullet = format!("- **{label}**");
                if let Some(description) = option
                    .get("description")
                    .and_then(Value::as_str)
                    .filter(|description| !description.trim().is_empty())
                {
                    bullet.push_str(" — ");
                    bullet.push_str(description.trim());
                }
                lines.push(bullet);
            }
        }
    }
    lines.push(String::new());
    if fields.len() > 1 {
        lines.push("Reply in this chat with one line per question.".to_string());
    } else {
        lines.push("Reply in this chat with your answer.".to_string());
    }
    lines.join("\n")
}

fn session_title(prompt: &str) -> String {
    let collapsed = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut title: String = collapsed.chars().take(72).collect();
    if collapsed.chars().count() > 72 {
        title.push('…');
    }
    if title.is_empty() {
        "harn chat".to_string()
    } else {
        title
    }
}

fn parse_model(model: &str) -> Result<Value> {
    let (base, variant) = match model.split_once('#') {
        Some((base, variant)) => (base, Some(variant)),
        None => (model, None),
    };
    let (provider, id) = base.split_once('/').ok_or_else(|| {
        Error::InvalidInput(format!(
            "opencode model must be provider/model, got {model:?}"
        ))
    })?;
    if provider.is_empty() || id.is_empty() {
        return Err(Error::InvalidInput(format!(
            "opencode model must be provider/model, got {model:?}"
        )));
    }
    let mut value = json!({"providerID": provider, "id": id});
    if let Some(variant) = variant.filter(|variant| !variant.is_empty()) {
        value["variant"] = json!(variant);
    }
    Ok(value)
}

fn remaining(deadline: Instant) -> Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|left| !left.is_zero())
        .ok_or_else(turn_timeout)
}

fn turn_timeout() -> Error {
    Error::InvalidInput("opencode chat timed out".into())
}

struct SseStream {
    reader: BufReader<TcpStream>,
}

impl SseStream {
    fn wait_connected(&mut self, deadline: Instant) -> Result<()> {
        loop {
            match self.next_event(deadline)? {
                Some(event)
                    if event.get("type").and_then(Value::as_str) == Some("server.connected") =>
                {
                    return Ok(());
                }
                Some(_) => {}
                None => {
                    return Err(Error::InvalidInput(
                        "opencode event stream closed before connecting".into(),
                    ))
                }
            }
        }
    }

    fn next_event(&mut self, deadline: Instant) -> Result<Option<Value>> {
        loop {
            let left = remaining(deadline)?;
            self.reader
                .get_ref()
                .set_read_timeout(Some(left))
                .map_err(|err| Error::io("set OpenCode event timeout", err))?;
            let mut line = String::new();
            let read = self.reader.read_line(&mut line).map_err(|err| {
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) {
                    turn_timeout()
                } else {
                    Error::io("read OpenCode event stream", err)
                }
            })?;
            if read == 0 {
                return Ok(None);
            }
            let line = line.trim_end_matches(['\r', '\n']);
            if line.is_empty() || line.starts_with(':') {
                continue;
            }
            let Some(payload) = line.strip_prefix("data:") else {
                continue;
            };
            let payload = payload.trim_start();
            if payload.is_empty() {
                continue;
            }
            if let Ok(value) = serde_json::from_str::<Value>(payload) {
                return Ok(Some(value));
            }
        }
    }
}

enum TurnProgress {
    Continue,
    Finished,
    Question,
    Failed(Error),
}

struct TurnState {
    session_id: String,
    workspace: PathBuf,
    outcome: ChatOutcome,
    text_part: Option<(String, u64)>,
    reasoning_part: Option<(String, u64)>,
    tool_names: HashMap<String, String>,
    tool_inputs: HashMap<String, Value>,
    saw_step_end: bool,
}

impl TurnState {
    fn new(session_id: String, workspace: PathBuf) -> Self {
        Self {
            session_id,
            workspace,
            outcome: ChatOutcome {
                session_id: None,
                finish_reason: "stop".to_string(),
                ..ChatOutcome::default()
            },
            text_part: None,
            reasoning_part: None,
            tool_names: HashMap::new(),
            tool_inputs: HashMap::new(),
            saw_step_end: false,
        }
    }

    fn into_outcome(mut self) -> ChatOutcome {
        self.outcome.session_id = Some(self.session_id);
        self.outcome
    }

    fn handle_event(
        &mut self,
        event: &Value,
        on_delta: &mut dyn FnMut(ChatDelta<'_>) -> Result<()>,
    ) -> Result<TurnProgress> {
        let event_type = event
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let data = event.get("data").unwrap_or(&Value::Null);
        if event_type == "form.created" {
            let Some(form) = data.get("form") else {
                return Ok(TurnProgress::Continue);
            };
            if form.get("sessionID").and_then(Value::as_str) != Some(self.session_id.as_str()) {
                return Ok(TurnProgress::Continue);
            }
            if !self.outcome.text.is_empty() {
                self.emit_text("\n\n", on_delta)?;
            }
            let question = format_form_question(form);
            self.emit_text(&question, on_delta)?;
            return Ok(TurnProgress::Question);
        }
        if data.get("sessionID").and_then(Value::as_str) != Some(self.session_id.as_str()) {
            return Ok(TurnProgress::Continue);
        }
        match event_type {
            "session.text.delta" => {
                let Some(delta) = data.get("delta").and_then(Value::as_str) else {
                    return Ok(TurnProgress::Continue);
                };
                let key = part_key(data);
                if self.text_part.as_ref() != Some(&key) {
                    if !self.outcome.text.is_empty() {
                        self.emit_text("\n\n", on_delta)?;
                    }
                    self.text_part = Some(key);
                }
                if !delta.is_empty() {
                    self.emit_text(delta, on_delta)?;
                }
            }
            "session.reasoning.delta" => {
                let Some(delta) = data.get("delta").and_then(Value::as_str) else {
                    return Ok(TurnProgress::Continue);
                };
                let key = part_key(data);
                if self.reasoning_part.as_ref() != Some(&key) {
                    if !self.outcome.reasoning.is_empty() {
                        self.emit_reasoning("\n\n", on_delta)?;
                    }
                    self.reasoning_part = Some(key);
                }
                if !delta.is_empty() {
                    self.emit_reasoning(delta, on_delta)?;
                }
            }
            "session.text.ended" => {
                if self.outcome.text.is_empty() {
                    if let Some(text) = data.get("text").and_then(Value::as_str) {
                        if !text.is_empty() {
                            self.emit_text(text, on_delta)?;
                        }
                    }
                }
            }
            "session.reasoning.ended" => {
                if self.outcome.reasoning.is_empty() {
                    if let Some(text) = data.get("text").and_then(Value::as_str) {
                        if !text.is_empty() {
                            self.emit_reasoning(text, on_delta)?;
                        }
                    }
                }
            }
            "session.tool.input.started" => {
                if let (Some(id), Some(name)) = (
                    data.get("id").and_then(Value::as_str),
                    data.get("name").and_then(Value::as_str),
                ) {
                    self.tool_names.insert(id.to_string(), name.to_string());
                }
            }
            "session.tool.called" => {
                if let (Some(id), Some(input)) =
                    (data.get("id").and_then(Value::as_str), data.get("input"))
                {
                    self.tool_inputs.insert(id.to_string(), input.clone());
                }
            }
            "session.tool.success" => {
                let id = data.get("id").and_then(Value::as_str);
                let name = id.and_then(|id| self.tool_names.remove(id));
                let input = id.and_then(|id| self.tool_inputs.remove(id));
                let mut emitted = false;
                if let Some(files) = data.pointer("/metadata/files").and_then(Value::as_array) {
                    for file in files {
                        if let Some(diff) = parse_tool_diff(file) {
                            emitted = true;
                            self.outcome.diffs.push(diff.clone());
                            on_delta(ChatDelta::Diff(&diff))?;
                        }
                    }
                }
                let looks_written = input.as_ref().is_some_and(|input| {
                    input.get("path").and_then(Value::as_str).is_some()
                        && input.get("content").and_then(Value::as_str).is_some()
                });
                if !emitted && (name.as_deref() == Some("write") || looks_written) {
                    if let Some(diff) = input
                        .as_ref()
                        .and_then(|input| parse_write_diff(input, &self.workspace))
                    {
                        self.outcome.diffs.push(diff.clone());
                        on_delta(ChatDelta::Diff(&diff))?;
                    }
                }
            }
            "session.tool.failed" => {
                if let Some(id) = data.get("id").and_then(Value::as_str) {
                    self.tool_names.remove(id);
                    self.tool_inputs.remove(id);
                }
            }
            "session.step.ended" => {
                self.saw_step_end = true;
                add_usage(&mut self.outcome.usage, data);
                if let Some(finish) = data.get("finish").and_then(Value::as_str) {
                    self.outcome.finish_reason = map_finish(finish).to_string();
                }
            }
            "session.step.failed" => {
                add_usage(&mut self.outcome.usage, data);
                let detail = error_detail(data.get("error"))
                    .unwrap_or_else(|| "opencode step failed".to_string());
                return Ok(TurnProgress::Failed(Error::InvalidInput(format!(
                    "opencode chat failed: {detail}"
                ))));
            }
            "session.execution.failed" => {
                let detail = error_detail(data.get("error"))
                    .unwrap_or_else(|| "opencode execution failed".to_string());
                return Ok(TurnProgress::Failed(Error::InvalidInput(format!(
                    "opencode chat failed: {detail}"
                ))));
            }
            "session.execution.interrupted" => {
                let reason = data
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                return Ok(TurnProgress::Failed(Error::InvalidInput(format!(
                    "opencode chat interrupted ({reason})"
                ))));
            }
            "permission.asked" => {
                let action = data
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("action");
                let resources = data
                    .get("resources")
                    .and_then(Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_default();
                return Ok(TurnProgress::Failed(Error::InvalidInput(format!(
                    "opencode requested permission ({action} {resources}); grant it in the profile/agent or use a non-interactive profile"
                ))));
            }
            "session.execution.succeeded" => {
                if !self.saw_step_end {
                    self.outcome.finish_reason = "stop".to_string();
                }
                return Ok(TurnProgress::Finished);
            }
            _ => {}
        }
        Ok(TurnProgress::Continue)
    }

    fn emit_text(
        &mut self,
        chunk: &str,
        on_delta: &mut dyn FnMut(ChatDelta<'_>) -> Result<()>,
    ) -> Result<()> {
        self.outcome.text.push_str(chunk);
        on_delta(ChatDelta::Text(chunk))
    }

    fn emit_reasoning(
        &mut self,
        chunk: &str,
        on_delta: &mut dyn FnMut(ChatDelta<'_>) -> Result<()>,
    ) -> Result<()> {
        self.outcome.reasoning.push_str(chunk);
        on_delta(ChatDelta::Reasoning(chunk))
    }
}

fn parse_tool_diff(file: &Value) -> Option<ChatDiff> {
    let path = file.get("file").and_then(Value::as_str)?.trim();
    let patch = file.get("patch").and_then(Value::as_str)?.trim_end();
    if path.is_empty() || patch.is_empty() {
        return None;
    }
    Some(ChatDiff {
        file: path.to_string(),
        patch: patch.to_string(),
        status: file
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("modified")
            .to_string(),
        additions: file.get("additions").and_then(Value::as_u64).unwrap_or(0),
        deletions: file.get("deletions").and_then(Value::as_u64).unwrap_or(0),
    })
}

fn parse_write_diff(input: &Value, workspace: &Path) -> Option<ChatDiff> {
    let path = input.get("path").and_then(Value::as_str)?.trim();
    let content = input.get("content").and_then(Value::as_str)?;
    if path.is_empty() {
        return None;
    }
    let file = Path::new(path);
    let display = file
        .strip_prefix(workspace)
        .ok()
        .and_then(|relative| relative.to_str())
        .filter(|relative| !relative.is_empty())
        .unwrap_or(path)
        .to_string();
    let lines: Vec<&str> = content.lines().collect();
    let additions = lines.len() as u64;
    let mut patch = format!("--- /dev/null\n+++ b/{display}\n");
    if lines.is_empty() {
        patch.push_str("@@ -0,0 +0,0 @@\n");
    } else {
        patch.push_str(&format!("@@ -0,0 +1,{additions} @@\n"));
        for line in lines {
            patch.push('+');
            patch.push_str(line);
            patch.push('\n');
        }
    }
    Some(ChatDiff {
        file: display,
        patch: patch.trim_end().to_string(),
        status: "written".to_string(),
        additions,
        deletions: 0,
    })
}

fn part_key(data: &Value) -> (String, u64) {
    (
        data.get("assistantMessageID")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        data.get("ordinal").and_then(Value::as_u64).unwrap_or(0),
    )
}

fn add_usage(usage: &mut ChatUsage, data: &Value) {
    if let Some(tokens) = data.get("tokens") {
        usage.input += tokens.get("input").and_then(Value::as_u64).unwrap_or(0);
        usage.output += tokens.get("output").and_then(Value::as_u64).unwrap_or(0);
        usage.reasoning += tokens.get("reasoning").and_then(Value::as_u64).unwrap_or(0);
    }
    usage.cost += data.get("cost").and_then(Value::as_f64).unwrap_or(0.0);
}

fn map_finish(finish: &str) -> &'static str {
    match finish {
        "length" => "length",
        "content-filter" => "content_filter",
        _ => "stop",
    }
}

fn error_detail(value: Option<&Value>) -> Option<String> {
    let value = value?;
    let message = value
        .get("message")
        .and_then(Value::as_str)
        .or_else(|| value.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| value.to_string());
    Some(truncate(&message, 1000))
}

fn truncate(text: &str, max: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let mut short: String = text.chars().take(max).collect();
        short.push('…');
        short
    }
}

fn http_error(context: &str, status: u16, body: &[u8]) -> Error {
    let text = String::from_utf8_lossy(body);
    let detail = serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|value| {
            value
                .pointer("/data/message")
                .or_else(|| value.get("message"))
                .or_else(|| value.pointer("/error/message"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| text.trim().to_string());
    Error::InvalidInput(format!(
        "opencode {context} failed (HTTP {status}): {}",
        truncate(&detail, 1000)
    ))
}

fn read_status_line(reader: &mut BufReader<TcpStream>) -> Result<u16> {
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|err| Error::io("read OpenCode response status", err))?;
    let mut parts = line.split_whitespace();
    let _version = parts.next();
    let status = parts
        .next()
        .ok_or_else(|| Error::InvalidInput("OpenCode returned an empty HTTP response".into()))?
        .parse()
        .map_err(|_| Error::InvalidInput(format!("invalid OpenCode HTTP status: {line:?}")))?;
    Ok(status)
}

fn read_headers(reader: &mut BufReader<TcpStream>) -> Result<Vec<(String, String)>> {
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        let read = reader
            .read_line(&mut line)
            .map_err(|err| Error::io("read OpenCode response headers", err))?;
        if read == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((name, value)) = line.trim_end_matches(['\r', '\n']).split_once(':') {
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
        }
    }
    Ok(headers)
}

fn header_value<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

fn read_http_response(stream: TcpStream) -> Result<(u16, Vec<u8>)> {
    let mut reader = BufReader::new(stream);
    let status = read_status_line(&mut reader)?;
    let headers = read_headers(&mut reader)?;
    let mut body = Vec::new();
    if header_value(&headers, "transfer-encoding")
        .is_some_and(|value| value.to_ascii_lowercase().contains("chunked"))
    {
        read_chunked(&mut reader, &mut body)?;
    } else if let Some(length) =
        header_value(&headers, "content-length").and_then(|value| value.parse::<usize>().ok())
    {
        if length > MAX_RESPONSE {
            return Err(Error::InvalidInput("OpenCode response too large".into()));
        }
        body.resize(length, 0);
        reader
            .read_exact(&mut body)
            .map_err(|err| Error::io("read OpenCode response body", err))?;
    } else {
        reader
            .take((MAX_RESPONSE + 1) as u64)
            .read_to_end(&mut body)
            .map_err(|err| Error::io("read OpenCode response body", err))?;
    }
    if body.len() > MAX_RESPONSE {
        return Err(Error::InvalidInput("OpenCode response too large".into()));
    }
    Ok((status, body))
}

fn read_chunked(reader: &mut impl BufRead, out: &mut Vec<u8>) -> Result<()> {
    loop {
        let mut line = String::new();
        let read = reader
            .read_line(&mut line)
            .map_err(|err| Error::io("read OpenCode chunk header", err))?;
        if read == 0 {
            break;
        }
        let size_text = line.trim().split(';').next().unwrap_or_default();
        let size = usize::from_str_radix(size_text, 16)
            .map_err(|_| Error::InvalidInput(format!("invalid OpenCode chunk size: {line:?}")))?;
        if size == 0 {
            loop {
                let mut trailer = String::new();
                let read = reader
                    .read_line(&mut trailer)
                    .map_err(|err| Error::io("read OpenCode chunk trailer", err))?;
                if read == 0 || trailer == "\r\n" || trailer == "\n" {
                    break;
                }
            }
            break;
        }
        if out
            .len()
            .checked_add(size)
            .map_or(true, |length| length > MAX_RESPONSE)
        {
            return Err(Error::InvalidInput("OpenCode response too large".into()));
        }
        let start = out.len();
        out.resize(start + size, 0);
        reader
            .read_exact(&mut out[start..])
            .map_err(|err| Error::io("read OpenCode chunk body", err))?;
        let mut crlf = [0u8; 2];
        reader
            .read_exact(&mut crlf)
            .map_err(|err| Error::io("read OpenCode chunk terminator", err))?;
    }
    Ok(())
}

struct ServerGuard {
    child: Child,
    pid: u32,
}

impl Drop for ServerGuard {
    fn drop(&mut self) {
        send_signal("TERM", self.pid);
        let deadline = Instant::now() + SHUTDOWN_TIMEOUT;
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(25));
                }
                _ => break,
            }
        }
        send_signal("KILL", self.pid);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn send_signal(signal: &str, pid: u32) {
    #[cfg(unix)]
    {
        let _ = Command::new("kill")
            .args(["-s", signal, "--", &format!("-{pid}")])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

fn spawn_private_server(
    request: &ChatRequest,
    deadline: Instant,
) -> Result<(Endpoint, ServerGuard)> {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .map_err(|err| Error::io("pick an OpenCode server port", err))?;
    let port = listener
        .local_addr()
        .map_err(|err| Error::io("read OpenCode server port", err))?
        .port();
    drop(listener);
    let program = env::var("HARNESSER_OPENCODE_BIN").unwrap_or_else(|_| "opencode".to_string());
    let nonce = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
    let password = format!(
        "harn-{}-{}-{nonce}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    );
    let mut command = Command::new(&program);
    command
        .args(["serve", "--hostname", "127.0.0.1", "--port"])
        .arg(port.to_string())
        .current_dir(&request.workspace)
        .env("OPENCODE_CONFIG_DIR", &request.config_dir)
        .env("OPENCODE_CONFIG", request.config_dir.join("overrides.json"))
        .env("HARNESSER_PROFILE", &request.profile)
        .env("OPENCODE_SERVER_PASSWORD", &password)
        .env_remove("OPENCODE_CONFIG_CONTENT")
        .env_remove("OPENCODE_CLI_CONFIG_CONTENT")
        .env_remove("HARNESSER_OPENAI_API_KEY")
        .env_remove("HARNESSER_API_KEY")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let child = command
        .spawn()
        .map_err(|err| Error::io(format!("start {program} serve"), err))?;
    let pid = child.id();
    let mut guard = ServerGuard { child, pid };
    let endpoint = Endpoint::parse(&format!("http://127.0.0.1:{port}"), &password)?;
    let startup_deadline = deadline.min(Instant::now() + STARTUP_TIMEOUT);
    loop {
        match guard.child.try_wait() {
            Ok(Some(status)) => {
                return Err(Error::InvalidInput(format!(
                    "opencode server exited before it was ready ({status})"
                )));
            }
            Ok(None) => {}
            Err(err) => return Err(Error::io("check opencode server", err)),
        }
        if Instant::now() >= startup_deadline {
            return Err(Error::InvalidInput(
                "opencode server did not become ready".into(),
            ));
        }
        if let Ok((200, _)) = endpoint.request(
            "GET",
            "/api/info",
            None,
            Instant::now() + Duration::from_secs(2),
        ) {
            return Ok((endpoint, guard));
        }
        thread::sleep(Duration::from_millis(75));
    }
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut output = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let triple = (b0 << 16) | (b1 << 8) | b2;
        output.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        output.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            output.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            output.push('=');
        }
        if chunk.len() > 2 {
            output.push(TABLE[(triple & 0x3f) as usize] as char);
        } else {
            output.push('=');
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_encodes_basic_auth() {
        assert_eq!(
            base64_encode(b"opencode:testpass"),
            "b3BlbmNvZGU6dGVzdHBhc3M="
        );
        assert_eq!(base64_encode(b"a"), "YQ==");
        assert_eq!(base64_encode(b"ab"), "YWI=");
        assert_eq!(base64_encode(b"abc"), "YWJj");
    }

    #[test]
    fn parses_models_and_titles() {
        assert_eq!(
            parse_model("local/qwen4-256k#off").unwrap(),
            json!({"providerID": "local", "id": "qwen4-256k", "variant": "off"})
        );
        assert!(parse_model("missing-provider").is_err());
        assert_eq!(session_title("  hello\nworld  "), "hello world");
    }

    #[test]
    fn streams_text_reasoning_and_usage_from_events() {
        let mut state = TurnState::new("ses_1".into(), PathBuf::new());
        let mut deltas = Vec::new();
        let events = [
            json!({"type":"session.text.delta","data":{"sessionID":"ses_other","assistantMessageID":"m0","ordinal":0,"delta":"ignore"}}),
            json!({"type":"session.reasoning.delta","data":{"sessionID":"ses_1","assistantMessageID":"m1","ordinal":0,"delta":"Think "}}),
            json!({"type":"session.reasoning.delta","data":{"sessionID":"ses_1","assistantMessageID":"m1","ordinal":0,"delta":"hard."}}),
            json!({"type":"session.text.delta","data":{"sessionID":"ses_1","assistantMessageID":"m1","ordinal":0,"delta":"Hel"}}),
            json!({"type":"session.text.delta","data":{"sessionID":"ses_1","assistantMessageID":"m1","ordinal":0,"delta":"lo"}}),
            json!({"type":"session.tool.success","data":{"sessionID":"ses_1","id":"call_1","content":[],"metadata":{"files":[{"file":"note.txt","patch":"@@ -0,0 +1 @@\n+hi","status":"added","additions":1,"deletions":0}]}}}),
            json!({"type":"session.step.ended","data":{"sessionID":"ses_1","finish":"stop","cost":0.25,"tokens":{"input":10,"output":4,"reasoning":3}}}),
            json!({"type":"session.execution.succeeded","data":{"sessionID":"ses_1"}}),
        ];
        let mut finished = false;
        for event in events {
            match state
                .handle_event(&event, &mut |delta| {
                    deltas.push(match delta {
                        ChatDelta::Text(text) => format!("t:{text}"),
                        ChatDelta::Reasoning(text) => format!("r:{text}"),
                        ChatDelta::Diff(diff) => format!("d:{}", diff.file),
                    });
                    Ok(())
                })
                .unwrap()
            {
                TurnProgress::Continue => {}
                TurnProgress::Finished => finished = true,
                TurnProgress::Question => panic!("unexpected question"),
                TurnProgress::Failed(err) => panic!("{err}"),
            }
        }
        assert!(finished);
        let outcome = state.into_outcome();
        assert_eq!(outcome.text, "Hello");
        assert_eq!(outcome.reasoning, "Think hard.");
        assert_eq!(outcome.session_id.as_deref(), Some("ses_1"));
        assert_eq!(outcome.usage.input, 10);
        assert_eq!(outcome.usage.output, 4);
        assert_eq!(outcome.usage.reasoning, 3);
        assert_eq!(outcome.usage.cost, 0.25);
        assert_eq!(outcome.diffs.len(), 1);
        assert_eq!(outcome.diffs[0].file, "note.txt");
        assert_eq!(outcome.diffs[0].status, "added");
        assert_eq!(
            deltas,
            ["r:Think ", "r:hard.", "t:Hel", "t:lo", "d:note.txt"]
        );
    }

    #[test]
    fn emits_a_diff_for_write_tool_output_without_metadata() {
        let mut state = TurnState::new("ses_1".into(), PathBuf::from("/work"));
        let events = [
            json!({"type":"session.tool.input.started","data":{"sessionID":"ses_1","assistantMessageID":"m1","id":"call_1","name":"write"}}),
            json!({"type":"session.tool.called","data":{"sessionID":"ses_1","assistantMessageID":"m1","id":"call_1","input":{"path":"/work/notes/new.txt","content":"one\ntwo"},"executed":true}}),
            json!({"type":"session.tool.success","data":{"sessionID":"ses_1","assistantMessageID":"m1","id":"call_1","content":[],"metadata":{"truncated":false},"executed":true}}),
        ];
        let mut diffs = Vec::new();
        for event in events {
            match state
                .handle_event(&event, &mut |delta| {
                    if let ChatDelta::Diff(diff) = delta {
                        diffs.push(diff.clone());
                    }
                    Ok(())
                })
                .unwrap()
            {
                TurnProgress::Continue => {}
                TurnProgress::Finished | TurnProgress::Question => {}
                TurnProgress::Failed(err) => panic!("{err}"),
            }
        }
        assert_eq!(diffs.len(), 1);
        assert_eq!(diffs[0].file, "notes/new.txt");
        assert_eq!(diffs[0].status, "written");
        assert_eq!(diffs[0].additions, 2);
        assert!(diffs[0].patch.contains("+++ b/notes/new.txt"));
        assert!(diffs[0].patch.contains("+one\n+two"));
        assert_eq!(state.into_outcome().diffs, diffs);
    }

    #[test]
    fn reports_execution_and_permission_errors() {
        let mut state = TurnState::new("ses_1".into(), PathBuf::new());
        let event = json!({"type":"session.execution.failed","data":{"sessionID":"ses_1","error":{"type":"provider","message":"no credit"}}});
        match state.handle_event(&event, &mut |_| Ok(())).unwrap() {
            TurnProgress::Failed(err) => assert!(err.to_string().contains("no credit")),
            _ => panic!("expected failure"),
        }
        let permission = json!({"type":"permission.asked","data":{"sessionID":"ses_1","action":"shell","resources":["git push *"]}});
        match state.handle_event(&permission, &mut |_| Ok(())).unwrap() {
            TurnProgress::Failed(err) => assert!(err.to_string().contains("permission")),
            _ => panic!("expected permission failure"),
        }
    }

    #[test]
    fn runs_against_server_api_and_streams_events() {
        use std::fs;
        use std::sync::{Arc, Mutex};
        use std::thread;

        fn read_request(stream: &mut TcpStream) -> (String, String, Vec<u8>, String) {
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let mut parts = line.split_whitespace();
            let method = parts.next().unwrap_or_default().to_string();
            let path = parts.next().unwrap_or_default().to_string();
            let mut length = 0usize;
            let mut authorization = String::new();
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                let header = header.trim_end_matches(['\r', '\n']);
                if header.is_empty() {
                    break;
                }
                if let Some((name, value)) = header.split_once(':') {
                    if name.eq_ignore_ascii_case("content-length") {
                        length = value.trim().parse().unwrap_or(0);
                    } else if name.eq_ignore_ascii_case("authorization") {
                        authorization = value.trim().to_string();
                    }
                }
            }
            let mut body = vec![0u8; length];
            reader.read_exact(&mut body).unwrap();
            (method, path, body, authorization)
        }

        fn respond(stream: &mut TcpStream, status: u16, value: &Value) {
            let body = serde_json::to_vec(value).unwrap();
            let head = format!(
                "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(head.as_bytes()).unwrap();
            stream.write_all(&body).unwrap();
        }

        let recorded = Arc::new(Mutex::new(Vec::<(String, String, Vec<u8>, String)>::new()));
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let events = vec![
            json!({"type":"session.reasoning.delta","data":{"sessionID":"ses_fake","assistantMessageID":"m1","ordinal":0,"delta":"think"}}),
            json!({"type":"session.text.delta","data":{"sessionID":"ses_fake","assistantMessageID":"m1","ordinal":0,"delta":"hello"}}),
            json!({"type":"session.step.ended","data":{"sessionID":"ses_fake","finish":"stop","cost":0.0,"tokens":{"input":5,"output":1,"reasoning":2}}}),
            json!({"type":"session.execution.succeeded","data":{"sessionID":"ses_fake"}}),
        ];
        let fake_recorded = recorded.clone();
        thread::spawn(move || {
            for _ in 0..4 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let recorded = fake_recorded.clone();
                let events = events.clone();
                thread::spawn(move || {
                    let (method, path, body, authorization) = read_request(&mut stream);
                    recorded.lock().unwrap().push((
                        format!("{method} {path}"),
                        path.clone(),
                        body,
                        authorization,
                    ));
                    if path == "/api/event" && method == "GET" {
                        let mut response = String::from(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n",
                        );
                        response.push_str(
                            "data: {\"type\":\"server.connected\",\"data\":{}}\n\n: heartbeat\n\n",
                        );
                        for event in &events {
                            response.push_str(&format!(
                                "data: {}\n\n",
                                serde_json::to_string(event).unwrap()
                            ));
                        }
                        stream.write_all(response.as_bytes()).unwrap();
                    } else if method == "POST" && path == "/api/session" {
                        respond(&mut stream, 200, &json!({"data":{"id":"ses_fake"}}));
                    } else if method == "GET" && path == "/api/session/ses_fake/form" {
                        respond(&mut stream, 200, &json!({"data":[]}));
                    } else if method == "POST" && path == "/api/session/ses_fake/prompt" {
                        respond(&mut stream, 200, &json!({"data":{}}));
                    } else {
                        respond(&mut stream, 404, &json!({"data":{"message":"not found"}}));
                    }
                });
            }
        });
        let root = std::env::temp_dir().join(format!(
            "harnesser-chat-api-{}-{}",
            std::process::id(),
            NEXT_TOKEN.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join("work")).unwrap();
        fs::create_dir_all(root.join("config")).unwrap();
        let endpoint = Endpoint::parse(&format!("http://127.0.0.1:{port}"), "testpass").unwrap();
        let request = ChatRequest {
            profile: "minimal".into(),
            config_dir: root.join("config"),
            agent: Some("architect".into()),
            model: Some("local/qwen4-256k".into()),
            session: None,
            prompt: "say hello".into(),
            workspace: root.join("work"),
            timeout: Duration::from_secs(5),
        };
        let mut deltas = Vec::new();
        let outcome = run_against(
            &endpoint,
            &request,
            Instant::now() + request.timeout,
            &mut |delta| {
                deltas.push(match delta {
                    ChatDelta::Text(text) => format!("t:{text}"),
                    ChatDelta::Reasoning(text) => format!("r:{text}"),
                    ChatDelta::Diff(diff) => format!("d:{}", diff.file),
                });
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(outcome.text, "hello");
        assert_eq!(outcome.reasoning, "think");
        assert_eq!(outcome.session_id.as_deref(), Some("ses_fake"));
        assert_eq!(outcome.usage.input, 5);
        assert_eq!(outcome.usage.output, 1);
        assert_eq!(outcome.usage.reasoning, 2);
        assert_eq!(deltas, ["r:think", "t:hello"]);

        let recorded = recorded.lock().unwrap();
        assert_eq!(recorded.len(), 4);
        for (_, _, _, auth) in recorded.iter() {
            assert_eq!(auth, "Basic b3BlbmNvZGU6dGVzdHBhc3M=");
        }
        let create = recorded
            .iter()
            .find(|(line, _, _, _)| line == "POST /api/session")
            .unwrap();
        let create_body: Value = serde_json::from_slice(&create.2).unwrap();
        assert_eq!(create_body["agent"], "architect");
        assert_eq!(
            create_body["model"],
            json!({"providerID": "local", "id": "qwen4-256k"})
        );
        assert_eq!(create_body["title"], "say hello");
        let prompt = recorded
            .iter()
            .find(|(line, _, _, _)| line == "POST /api/session/ses_fake/prompt")
            .unwrap();
        let prompt_body: Value = serde_json::from_slice(&prompt.2).unwrap();
        assert_eq!(prompt_body["text"], "say hello");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn formats_questions_and_maps_answers() {
        let form = json!({
            "id": "frm_1",
            "sessionID": "ses_1",
            "title": "Questions",
            "fields": [
                {
                    "key": "q0",
                    "title": "Write what?",
                    "description": "What would you like me to write?",
                    "type": "string",
                    "options": [
                        {"value": "doc", "label": "A short text/doc", "description": "A README or notes"}
                    ]
                }
            ]
        });
        let question = format_form_question(&form);
        assert!(question.contains("**Write what?** — What would you like me to write?"));
        assert!(question.contains("- **A short text/doc** — A README or notes"));
        assert!(question.contains("Reply in this chat with your answer."));
        assert_eq!(
            form_answer(&form, "a poem").unwrap(),
            json!({"q0": "a poem"})
        );

        let multi = json!({
            "id": "frm_2",
            "sessionID": "ses_1",
            "title": "Questions",
            "fields": [
                {"key": "q0", "title": "What?", "type": "string"},
                {"key": "q1", "title": "How many?", "type": "integer"},
                {"key": "q2", "title": "Really?", "type": "boolean"}
            ]
        });
        assert_eq!(
            form_answer(&multi, "a script\n3\nyes").unwrap(),
            json!({"q0": "a script", "q1": 3, "q2": true})
        );
        assert!(format_form_question(&multi).contains("one line per question"));

        let mut state = TurnState::new("ses_1".into(), PathBuf::new());
        let event = json!({"type": "form.created", "data": {"form": form}});
        let mut deltas = String::new();
        match state
            .handle_event(&event, &mut |delta| {
                if let ChatDelta::Text(text) = delta {
                    deltas.push_str(text);
                }
                Ok(())
            })
            .unwrap()
        {
            TurnProgress::Question => {}
            _ => panic!("expected question"),
        }
        assert!(deltas.contains("**Write what?**"));
        let outcome = state.into_outcome();
        assert!(outcome
            .text
            .contains("Reply in this chat with your answer."));
    }

    #[test]
    fn answers_a_pending_form_on_the_next_request() {
        use std::fs;
        use std::sync::{Arc, Mutex};
        use std::thread;

        fn read_request(stream: &mut TcpStream) -> (String, String, Vec<u8>) {
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let mut parts = line.split_whitespace();
            let method = parts.next().unwrap_or_default().to_string();
            let path = parts.next().unwrap_or_default().to_string();
            let mut length = 0usize;
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                let header = header.trim_end_matches(['\r', '\n']);
                if header.is_empty() {
                    break;
                }
                if let Some((name, value)) = header.split_once(':') {
                    if name.eq_ignore_ascii_case("content-length") {
                        length = value.trim().parse().unwrap_or(0);
                    }
                }
            }
            let mut body = vec![0u8; length];
            reader.read_exact(&mut body).unwrap();
            (method, path, body)
        }
        fn respond(stream: &mut TcpStream, status: u16, value: &Value) {
            let body = serde_json::to_vec(value).unwrap();
            let head = format!(
                "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(head.as_bytes()).unwrap();
            stream.write_all(&body).unwrap();
        }

        let form = json!({
            "id": "frm_1",
            "sessionID": "ses_fake",
            "title": "Questions",
            "fields": [{
                "key": "q0",
                "title": "Write what?",
                "description": "Tell me what to write.",
                "type": "string"
            }]
        });
        let recorded = Arc::new(Mutex::new(Vec::<String>::new()));
        let form_fetches = Arc::new(Mutex::new(0usize));
        let event_fetches = Arc::new(Mutex::new(0usize));
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let fake_recorded = recorded.clone();
        let fake_form_fetches = form_fetches.clone();
        let fake_event_fetches = event_fetches.clone();
        thread::spawn(move || {
            for _ in 0..8 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let recorded = fake_recorded.clone();
                let form_fetches = fake_form_fetches.clone();
                let event_fetches = fake_event_fetches.clone();
                let form = form.clone();
                thread::spawn(move || {
                    let (method, path, body) = read_request(&mut stream);
                    recorded.lock().unwrap().push(format!("{method} {path}"));
                    if method == "POST" && path == "/api/session" {
                        respond(&mut stream, 200, &json!({"data":{"id":"ses_fake"}}));
                    } else if method == "GET" && path == "/api/session/ses_fake/form" {
                        let mut count = form_fetches.lock().unwrap();
                        *count += 1;
                        if *count == 1 {
                            respond(&mut stream, 200, &json!({"data":[]}));
                        } else {
                            respond(&mut stream, 200, &json!({"data":[form]}));
                        }
                    } else if method == "GET" && path == "/api/event" {
                        let mut count = event_fetches.lock().unwrap();
                        *count += 1;
                        let first = *count == 1;
                        let mut response = String::from(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n",
                        );
                        response.push_str("data: {\"type\":\"server.connected\",\"data\":{}}\n\n");
                        if first {
                            response.push_str(&format!(
                                "data: {}\n\n",
                                json!({"type":"form.created","data":{"form":form}})
                            ));
                        } else {
                            response.push_str(&format!(
                                "data: {}\n\n",
                                json!({"type":"session.text.delta","data":{"sessionID":"ses_fake","assistantMessageID":"m2","ordinal":0,"delta":"Finished."}})
                            ));
                            response.push_str(&format!(
                                "data: {}\n\n",
                                json!({"type":"session.execution.succeeded","data":{"sessionID":"ses_fake"}})
                            ));
                        }
                        stream.write_all(response.as_bytes()).unwrap();
                    } else if method == "POST" && path == "/api/session/ses_fake/prompt" {
                        respond(&mut stream, 200, &json!({"data":{}}));
                    } else if method == "POST" && path == "/api/session/ses_fake/form/frm_1/reply" {
                        let reply: Value = serde_json::from_slice(&body).unwrap();
                        recorded.lock().unwrap().push(format!(
                            "reply:{}",
                            reply["answer"]["q0"].as_str().unwrap_or("")
                        ));
                        stream
                            .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
                            .unwrap();
                    } else {
                        respond(&mut stream, 404, &json!({"data":{"message":"not found"}}));
                    }
                });
            }
        });
        let root = std::env::temp_dir().join(format!(
            "harnesser-chat-form-{}-{}",
            std::process::id(),
            NEXT_TOKEN.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join("work")).unwrap();
        fs::create_dir_all(root.join("config")).unwrap();
        let endpoint = Endpoint::parse(&format!("http://127.0.0.1:{port}"), "testpass").unwrap();
        let mut request = ChatRequest {
            profile: "minimal".into(),
            config_dir: root.join("config"),
            agent: Some("coder".into()),
            model: Some("local/qwen4-256k".into()),
            session: None,
            prompt: "write me something".into(),
            workspace: root.join("work"),
            timeout: Duration::from_secs(5),
        };
        let mut first_output = String::new();
        let first = run_against(
            &endpoint,
            &request,
            Instant::now() + request.timeout,
            &mut |delta| {
                if let ChatDelta::Text(text) = delta {
                    first_output.push_str(text);
                }
                Ok(())
            },
        )
        .unwrap();
        assert!(first_output.contains("**Write what?** — Tell me what to write."));
        assert!(first_output.contains("Reply in this chat with your answer."));
        assert_eq!(first.session_id.as_deref(), Some("ses_fake"));

        request.session = Some("ses_fake".into());
        request.prompt = "a short note about cats".into();
        let second = run_against(
            &endpoint,
            &request,
            Instant::now() + request.timeout,
            &mut |_| Ok(()),
        )
        .unwrap();
        assert_eq!(second.text, "Finished.");
        let recorded = recorded.lock().unwrap();
        assert!(recorded
            .iter()
            .any(|entry| entry == "reply:a short note about cats"));
        assert_eq!(
            recorded
                .iter()
                .filter(|entry| *entry == "POST /api/session/ses_fake/prompt")
                .count(),
            1
        );
        let _ = fs::remove_dir_all(&root);
    }
}
