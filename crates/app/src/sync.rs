//! `harn service`: link a profile to a service and sync profiles/catalog to it.
//!
//! A receiver runs `harn service serve <name>` next to the service that uses
//! the profile (on the homelab server, inside the t3code container). A sender
//! runs `harn service push <name>` when it changes, or `harn service watch
//! <name>` to push automatically. The link uses a shared secret token, sent
//! as `Authorization: Bearer ...`; the server should only be reachable over
//! loopback or a private encrypted network such as Tailscale HTTPS.

use harnesser_core::ports::ApplyMode;
use harnesser_core::services::{self, Service, Snapshot};
use harnesser_core::{Core, Error, Result};
use serde_json::{json, Value};
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

const MAX_HEADER: usize = 32 * 1024;
const MAX_BODY: usize = 64 * 1024 * 1024;
const DEFAULT_LISTEN: &str = "127.0.0.1:8095";
const DEFAULT_INTERVAL: u64 = 2;

pub fn run(core: &Core, args: &[String], json: bool) -> Result<i32> {
    let sub = args
        .first()
        .map(String::as_str)
        .filter(|value| !value.starts_with('-'))
        .ok_or_else(|| {
            Error::InvalidInput(
                "service takes bind, link, list, show, unlink, serve, push or watch".into(),
            )
        })?;
    let rest = &args[1..];
    match sub {
        "bind" => bind(core, rest, json),
        "link" => link(core, rest, json),
        "list" => list(core, json),
        "show" => show(core, rest, json),
        "unlink" => unlink(core, rest, json),
        "serve" => serve(core, rest),
        "push" => push_command(core, rest, json),
        "watch" => watch(core, rest),
        other => Err(Error::InvalidInput(format!(
            "unknown service command {other:?}; expected bind, link, list, show, unlink, serve, push or watch"
        ))),
    }
}

fn flag_value(args: &[String], flag: &str) -> Result<Option<String>> {
    let prefix = format!("{flag}=");
    let mut index = 0;
    while index < args.len() {
        if args[index] == flag {
            let Some(value) = args.get(index + 1) else {
                return Err(Error::InvalidInput(format!("{flag} requires a value")));
            };
            if value.starts_with("--") {
                return Err(Error::InvalidInput(format!("{flag} requires a value")));
            }
            return Ok(Some(value.clone()));
        }
        if let Some(value) = args[index].strip_prefix(&prefix) {
            return Ok(Some(value.to_string()));
        }
        index += 1;
    }
    Ok(None)
}

fn flag_present(args: &[String], flag: &str) -> bool {
    args.iter().any(|arg| arg == flag)
}

fn words(args: &[String], value_flags: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if arg == "--" {
            break;
        }
        if value_flags.contains(&arg.as_str()) {
            index += 2;
            continue;
        }
        if value_flags
            .iter()
            .any(|flag| arg.starts_with(&format!("{flag}=")))
        {
            index += 1;
            continue;
        }
        if arg.starts_with("--") {
            index += 1;
            continue;
        }
        out.push(arg.clone());
        index += 1;
    }
    out
}

fn word(args: &[String], index: usize, name: &str) -> Result<String> {
    words(args, &["--listen", "--token", "--token-file", "--interval"])
        .get(index)
        .cloned()
        .ok_or_else(|| Error::InvalidInput(format!("missing {name}")))
}

fn bind(core: &Core, args: &[String], json: bool) -> Result<i32> {
    let name = word(args, 0, "service name")?;
    let profile = word(args, 1, "profile id")?;
    services::validate_name(&name)?;
    harnesser_core::validate_id(&profile)?;
    let listen = flag_value(args, "--listen")?.unwrap_or_else(|| DEFAULT_LISTEN.to_string());
    if listen.trim().is_empty() {
        return Err(Error::InvalidInput("--listen cannot be empty".into()));
    }
    let mut services_map = services::all(&core.roots().config_dir)?;
    let entry = services_map.entry(name.clone()).or_default();
    entry.profile = Some(profile.clone());
    entry.listen = Some(listen.clone());
    let new_token = entry.token.is_none();
    if new_token {
        entry.token = Some(services::new_token()?);
    }
    let token = entry.token.clone().unwrap_or_default();
    services::save(&core.roots().config_dir, &services_map)?;
    if json {
        let mut data = json!({
            "service": name,
            "profile": profile,
            "listen": listen,
            "token_created": new_token,
        });
        if new_token || flag_present(args, "--show-token") {
            data["token"] = json!(token);
        }
        crate::print_json(&data, vec![])?;
    } else {
        println!("service {name} -> profile {profile} on {listen}");
        if new_token || flag_present(args, "--show-token") {
            println!("Pairing token: {token}");
        }
    }
    Ok(0)
}

fn link(core: &Core, args: &[String], json: bool) -> Result<i32> {
    let name = word(args, 0, "service name")?;
    let url = word(args, 1, "service URL")?;
    services::validate_name(&name)?;
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err(Error::InvalidInput(
            "service URL must start with http:// or https://".into(),
        ));
    }
    let token = if let Some(path) = flag_value(args, "--token-file")? {
        std::fs::read_to_string(&path)
            .map_err(|err| Error::io(format!("read {path}"), err))?
            .trim()
            .to_string()
    } else {
        flag_value(args, "--token")?
            .ok_or_else(|| Error::InvalidInput("link needs --token or --token-file".into()))?
    };
    if token.is_empty() {
        return Err(Error::InvalidInput("service token cannot be empty".into()));
    }
    let mut services_map = services::all(&core.roots().config_dir)?;
    let entry = services_map.entry(name.clone()).or_default();
    entry.url = Some(url.trim_end_matches('/').to_string());
    entry.token = Some(token);
    services::save(&core.roots().config_dir, &services_map)?;
    if json {
        crate::print_json(
            &json!({"service": name, "url": url, "linked": true}),
            vec![],
        )?;
    } else {
        println!("linked service {name} to {url}");
    }
    Ok(0)
}

fn list(core: &Core, json: bool) -> Result<i32> {
    let services_map = services::all(&core.roots().config_dir)?;
    let mut rows = Vec::new();
    for (name, service) in &services_map {
        rows.push(json!({
            "name": name,
            "profile": service.profile,
            "listen": service.listen,
            "url": service.url,
            "has_token": service.token.as_deref().is_some_and(|token| !token.is_empty()),
        }));
    }
    if json {
        crate::print_json(&json!({"services": rows}), vec![])?;
    } else if rows.is_empty() {
        println!(
            "no services in {}",
            services::file(&core.roots().config_dir).display()
        );
    } else {
        for (name, service) in &services_map {
            let mut parts = Vec::new();
            if let Some(profile) = &service.profile {
                parts.push(format!("profile {profile}"));
            }
            if let Some(listen) = &service.listen {
                parts.push(format!("listens on {listen}"));
            }
            if let Some(url) = &service.url {
                parts.push(format!("pushes to {url}"));
            }
            if service.token.is_some() {
                parts.push("token set".to_string());
            }
            println!("{name:<16} {}", parts.join(", "));
        }
    }
    Ok(0)
}

fn show(core: &Core, args: &[String], json: bool) -> Result<i32> {
    let name = word(args, 0, "service name")?;
    let service = services::get(&core.roots().config_dir, &name)?
        .ok_or_else(|| Error::InvalidInput(format!("service {name} is not configured")))?;
    let show_token = flag_present(args, "--show-token");
    if json {
        let mut data = json!({
            "service": name,
            "profile": service.profile,
            "listen": service.listen,
            "url": service.url,
            "has_token": service.token.is_some(),
        });
        if show_token {
            data["token"] = json!(service.token);
        }
        crate::print_json(&data, vec![])?;
    } else {
        println!("service {name}");
        if let Some(profile) = &service.profile {
            println!("  profile: {profile}");
        }
        if let Some(listen) = &service.listen {
            println!("  listen:  {listen}");
        }
        if let Some(url) = &service.url {
            println!("  url:     {url}");
        }
        if show_token {
            println!("  token:   {}", service.token.as_deref().unwrap_or(""));
        } else {
            println!(
                "  token:   {}",
                if service.token.is_some() {
                    "set (use --show-token to print)"
                } else {
                    "unset"
                }
            );
        }
    }
    Ok(0)
}

fn unlink(core: &Core, args: &[String], json: bool) -> Result<i32> {
    let name = word(args, 0, "service name")?;
    let removed = services::remove(&core.roots().config_dir, &name)?;
    if json {
        crate::print_json(&json!({"service": name, "removed": removed}), vec![])?;
    } else if removed {
        println!("removed service {name}");
    } else {
        println!("no service {name}");
    }
    Ok(0)
}

fn push_command(core: &Core, args: &[String], json: bool) -> Result<i32> {
    let name = word(args, 0, "service name")?;
    let service = services::get(&core.roots().config_dir, &name)?
        .ok_or_else(|| Error::InvalidInput(format!("service {name} is not configured")))?;
    let result = push(core, &name, &service)?;
    if json {
        crate::print_json(&result, vec![])?;
    } else {
        println!(
            "synced {name}: profile {}, {} changed",
            result["profile"].as_str().unwrap_or("?"),
            result["changed"].as_u64().unwrap_or(0)
        );
    }
    Ok(0)
}

fn watch(core: &Core, args: &[String]) -> Result<i32> {
    let name = word(args, 0, "service name")?;
    let service = services::get(&core.roots().config_dir, &name)?
        .ok_or_else(|| Error::InvalidInput(format!("service {name} is not configured")))?;
    if service.url.is_none() || service.token.is_none() {
        return Err(Error::InvalidInput(format!(
            "service {name} has no url/token; run `harn service link` first"
        )));
    }
    let interval = flag_value(args, "--interval")?
        .map(|value| value.parse::<u64>())
        .transpose()
        .map_err(|_| Error::InvalidInput("--interval takes seconds".into()))?
        .unwrap_or(DEFAULT_INTERVAL)
        .max(1);
    let mut last: Option<u64> = None;
    loop {
        match prepare_snapshot(core) {
            Ok(snapshot) => {
                let hash = hash_snapshot(&snapshot);
                if last != Some(hash) {
                    match push(core, &name, &service) {
                        Ok(result) => {
                            last = Some(hash);
                            println!(
                                "synced {name}: profile {}, {} changed ({} files)",
                                result["profile"].as_str().unwrap_or("?"),
                                result["changed"].as_u64().unwrap_or(0),
                                snapshot.file_count()
                            );
                            let _ = std::io::stdout().flush();
                        }
                        Err(err) => {
                            eprintln!("harn service watch {name}: {err}; retrying");
                            let _ = std::io::stderr().flush();
                        }
                    }
                }
            }
            Err(err) => {
                eprintln!("harn service watch {name}: {err}; retrying");
                let _ = std::io::stderr().flush();
            }
        }
        thread::sleep(Duration::from_secs(interval));
    }
}

fn prepare_snapshot(core: &Core) -> Result<Snapshot> {
    Snapshot::collect(core.roots())
}

fn hash_snapshot(snapshot: &Snapshot) -> u64 {
    let bytes = serde_json::to_vec(snapshot).unwrap_or_default();
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

fn push(core: &Core, _name: &str, service: &Service) -> Result<Value> {
    let url = service
        .url
        .as_deref()
        .ok_or_else(|| Error::InvalidInput("service has no url".into()))?;
    let token = service
        .token
        .as_deref()
        .ok_or_else(|| Error::InvalidInput("service has no token".into()))?;
    let snapshot = prepare_snapshot(core)?;
    let body = serde_json::to_vec(&snapshot)?;
    let endpoint = format!("{}/v1/sync", url.trim_end_matches('/'));
    let config = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .max_idle_connections(0)
        .timeout_global(Some(Duration::from_secs(60)))
        .build();
    let agent = ureq::Agent::new_with_config(config);
    let request = ureq::http::Request::builder()
        .method("POST")
        .uri(&endpoint)
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(body)
        .map_err(|err| Error::InvalidInput(format!("build sync request: {err}")))?;
    let mut response = agent
        .run(request)
        .map_err(|err| Error::InvalidInput(format!("sync request failed: {err}")))?;
    let status = response.status().as_u16();
    let text = response
        .body_mut()
        .read_to_string()
        .map_err(|err| Error::InvalidInput(format!("read sync response: {err}")))?;
    let value: Value =
        serde_json::from_str(&text).unwrap_or_else(|_| json!({"ok": false, "raw": text.trim()}));
    if !(200..300).contains(&status) {
        let message = value["message"].as_str().unwrap_or("sync failed");
        return Err(Error::InvalidInput(format!(
            "service rejected sync (HTTP {status}): {message}"
        )));
    }
    Ok(value)
}

fn serve(core: &Core, args: &[String]) -> Result<i32> {
    let name = word(args, 0, "service name")?;
    let service = services::get(&core.roots().config_dir, &name)?
        .ok_or_else(|| Error::InvalidInput(format!("service {name} is not configured")))?;
    let profile = service.profile.clone().ok_or_else(|| {
        Error::InvalidInput(format!("service {name} has no profile; run bind first"))
    })?;
    let listen = service
        .listen
        .clone()
        .ok_or_else(|| Error::InvalidInput(format!("service {name} has no listen address")))?;
    let token = service
        .token
        .clone()
        .filter(|token| !token.is_empty())
        .ok_or_else(|| Error::InvalidInput(format!("service {name} has no token")))?;
    // Fail before listening if the profile is missing or invalid.
    core.profile(&profile)?;
    let listener =
        TcpListener::bind(&listen).map_err(|err| Error::io(format!("bind {listen}"), err))?;
    println!("harn service {name}: listening on {listen} for profile {profile}");
    let _ = std::io::stdout().flush();
    std::thread::scope(|scope| -> Result<()> {
        for stream in listener.incoming() {
            match stream {
                Ok(stream) => {
                    let profile = profile.clone();
                    let token = token.clone();
                    let name = name.clone();
                    scope.spawn(move || {
                        let _ = handle_connection(stream, core, &name, &profile, &token);
                    });
                }
                Err(err) => return Err(Error::io("accept service connection", err)),
            }
        }
        Ok(())
    })?;
    Ok(0)
}

struct HttpRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

struct HttpFailure {
    status: u16,
    code: &'static str,
    message: String,
}

impl HttpFailure {
    fn new(status: u16, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }
}

fn handle_connection(
    mut stream: TcpStream,
    core: &Core,
    name: &str,
    profile: &str,
    token: &str,
) -> std::io::Result<()> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    let request = match read_request(&mut stream) {
        Ok(request) => request,
        Err(failure) => return send_json(&mut stream, failure.status, &failure_json(&failure)),
    };
    let result = route(core, name, profile, token, &request);
    match result {
        Ok((status, body)) => send_json(&mut stream, status, &body),
        Err(failure) => send_json(&mut stream, failure.status, &failure_json(&failure)),
    }
}

fn failure_json(failure: &HttpFailure) -> Value {
    json!({"ok": false, "error": failure.code, "message": failure.message})
}

fn route(
    core: &Core,
    name: &str,
    profile: &str,
    token: &str,
    request: &HttpRequest,
) -> std::result::Result<(u16, Value), HttpFailure> {
    if request.method == "GET" && request.path == "/health" {
        return Ok((200, json!({"ok": true})));
    }
    if request.path != "/v1/sync" {
        return Err(HttpFailure::new(404, "not_found", "Not found"));
    }
    if request.method != "POST" {
        return Err(HttpFailure::new(405, "method_not_allowed", "Use POST"));
    }
    let expected = format!("Bearer {token}");
    let given = request
        .headers
        .get("authorization")
        .cloned()
        .unwrap_or_default();
    if !services::constant_time_eq(&expected, &given) {
        return Err(HttpFailure::new(
            401,
            "unauthorized",
            "Invalid service token",
        ));
    }
    let snapshot: Snapshot = serde_json::from_slice(&request.body)
        .map_err(|err| HttpFailure::new(400, "bad_snapshot", format!("invalid snapshot: {err}")))?;
    let files_changed = snapshot
        .apply(core.roots())
        .map_err(|err| HttpFailure::new(400, "snapshot_failed", err.to_string()))?;
    let report = core
        .apply(profile, None, ApplyMode::Live)
        .map_err(|err| HttpFailure::new(500, "apply_failed", err.to_string()))?;
    Ok((
        200,
        json!({
            "ok": true,
            "service": name,
            "profile": profile,
            "files_changed": files_changed,
            "changed": report.changed.len(),
            "warnings": report.warnings,
        }),
    ))
}

fn read_request(stream: &mut TcpStream) -> std::result::Result<HttpRequest, HttpFailure> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 8192];
    let header_end = loop {
        if let Some(at) = find_bytes(&buffer, b"\r\n\r\n") {
            if at > MAX_HEADER {
                return Err(HttpFailure::new(
                    431,
                    "headers_too_large",
                    "Request headers too large",
                ));
            }
            break at;
        }
        if buffer.len() > MAX_HEADER {
            return Err(HttpFailure::new(
                431,
                "headers_too_large",
                "Request headers too large",
            ));
        }
        let count = stream
            .read(&mut chunk)
            .map_err(|err| HttpFailure::new(400, "bad_request", err.to_string()))?;
        if count == 0 {
            return Err(HttpFailure::new(400, "bad_request", "Incomplete request"));
        }
        buffer.extend_from_slice(&chunk[..count]);
    };
    let header_text = String::from_utf8_lossy(&buffer[..header_end]);
    let mut lines = header_text.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_string();
    let path = parts.next().unwrap_or_default().to_string();
    if method.is_empty() || path.is_empty() {
        return Err(HttpFailure::new(
            400,
            "bad_request",
            "Malformed request line",
        ));
    }
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    let content_length = headers
        .get("content-length")
        .map(|value| {
            value
                .parse::<usize>()
                .map_err(|_| HttpFailure::new(400, "bad_request", "Invalid Content-Length"))
        })
        .transpose()?
        .unwrap_or(0);
    if content_length > MAX_BODY {
        return Err(HttpFailure::new(
            413,
            "payload_too_large",
            "Snapshot too large",
        ));
    }
    let body_start = header_end + 4;
    let mut body = buffer[body_start..].to_vec();
    if body.len() > content_length {
        body.truncate(content_length);
    }
    while body.len() < content_length {
        let count = stream
            .read(&mut chunk)
            .map_err(|err| HttpFailure::new(400, "bad_request", err.to_string()))?;
        if count == 0 {
            return Err(HttpFailure::new(400, "bad_request", "Incomplete body"));
        }
        body.extend_from_slice(&chunk[..count]);
    }
    let content_type = headers
        .get("content-type")
        .map(|value| {
            value
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        })
        .unwrap_or_default();
    if method == "POST" && content_type != "application/json" {
        return Err(HttpFailure::new(
            415,
            "unsupported_media_type",
            "Send application/json",
        ));
    }
    Ok(HttpRequest {
        method,
        path,
        headers,
        body,
    })
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn send_json(stream: &mut TcpStream, status: u16, body: &Value) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(body).unwrap_or_else(|_| b"{}".to_vec());
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(&bytes)?;
    stream.flush()
}
