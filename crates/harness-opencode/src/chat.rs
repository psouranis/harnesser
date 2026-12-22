//! Non-interactive chat through OpenCode's JSON event stream.
//!
//! `opencode run --format json` prints one JSON object per event on stdout.
//! Text parts arrive with their accumulated text, so the adapter turns them
//! into deltas for the OpenAI facade and keeps the session id so the next
//! turn can continue the same harness session.

use harnesser_core::ports::{ChatOutcome, ChatRequest};
use harnesser_core::{Error, Result};
use serde_json::Value;
use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

pub fn run(
    request: &ChatRequest,
    on_delta: &mut dyn FnMut(&str) -> Result<()>,
) -> Result<ChatOutcome> {
    let mut child = spawn(request)?;
    let pid = child.id();
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| Error::InvalidInput("opencode chat stdout unavailable".into()))?;
    let stderr = child.stderr.take();

    let (sender, receiver) = mpsc::channel::<std::io::Result<String>>();
    let reader = thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {
                    let line = line.trim_end_matches(['\r', '\n']).to_string();
                    if sender.send(Ok(line)).is_err() {
                        break;
                    }
                }
                Err(err) => {
                    let _ = sender.send(Err(err));
                    break;
                }
            }
        }
    });
    let stderr_handle = thread::spawn(move || {
        let mut text = String::new();
        if let Some(mut stderr) = stderr {
            let _ = stderr.read_to_string(&mut text);
        }
        text
    });

    let deadline = Instant::now() + request.timeout;
    let mut outcome = ChatOutcome {
        finish_reason: "stop".to_string(),
        ..Default::default()
    };
    let mut part: Option<(Option<String>, String)> = None;
    let mut error_event: Option<String> = None;
    let mut timed_out = false;
    let mut stream_error: Option<Error> = None;
    let mut read_error: Option<std::io::Error> = None;

    loop {
        let now = Instant::now();
        if now >= deadline {
            timed_out = true;
            break;
        }
        match receiver.recv_timeout(deadline - now) {
            Ok(Ok(line)) => {
                if let Err(err) =
                    handle_line(&line, &mut outcome, &mut part, &mut error_event, on_delta)
                {
                    stream_error = Some(err);
                    break;
                }
            }
            Ok(Err(err)) => {
                read_error = Some(err);
                break;
            }
            Err(RecvTimeoutError::Timeout) => {
                timed_out = true;
                break;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }

    if timed_out || stream_error.is_some() || read_error.is_some() {
        kill_process_group(&mut child, pid);
    }
    let (status, wait_timed_out) = wait_until(&mut child, pid, deadline)?;
    timed_out |= wait_timed_out;
    let _ = reader.join();
    let stderr_text = stderr_handle.join().unwrap_or_default();

    if let Some(err) = stream_error {
        return Err(err);
    }
    if let Some(err) = read_error {
        return Err(Error::io("read opencode chat output", err));
    }
    if timed_out {
        return Err(Error::InvalidInput(format!(
            "opencode chat timed out after {}s",
            request.timeout.as_secs()
        )));
    }
    if !status.success() || error_event.is_some() {
        let detail = error_event
            .or_else(|| (!stderr_text.trim().is_empty()).then(|| stderr_text.trim().to_string()))
            .unwrap_or_else(|| format!("opencode exited with {status}"));
        return Err(Error::InvalidInput(format!(
            "opencode chat failed: {detail}"
        )));
    }
    Ok(outcome)
}

fn spawn(request: &ChatRequest) -> Result<Child> {
    let program =
        std::env::var("HARNESSER_OPENCODE_BIN").unwrap_or_else(|_| "opencode".to_string());
    let mut command = Command::new(&program);
    command
        .arg("run")
        .arg("--standalone")
        .arg("--format")
        .arg("json");
    if let Some(session) = &request.session {
        command.arg(format!("--session={session}"));
    }
    if let Some(agent) = &request.agent {
        command.arg(format!("--agent={agent}"));
    }
    if let Some(model) = &request.model {
        command.arg(format!("--model={model}"));
    }
    command
        .arg("--")
        .arg(&request.prompt)
        .current_dir(&request.workspace)
        .env("OPENCODE_CONFIG_DIR", &request.config_dir)
        .env("OPENCODE_CONFIG", request.config_dir.join("overrides.json"))
        .env("HARNESSER_PROFILE", &request.profile)
        .env_remove("OPENCODE_CONFIG_CONTENT")
        .env_remove("OPENCODE_CLI_CONFIG_CONTENT")
        .env_remove("HARNESSER_OPENAI_API_KEY")
        .env_remove("HARNESSER_API_KEY")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    command
        .spawn()
        .map_err(|err| Error::io(format!("start {program}"), err))
}

fn handle_line(
    line: &str,
    outcome: &mut ChatOutcome,
    part_state: &mut Option<(Option<String>, String)>,
    error_event: &mut Option<String>,
    on_delta: &mut dyn FnMut(&str) -> Result<()>,
) -> Result<()> {
    let Ok(value) = serde_json::from_str::<Value>(line.trim()) else {
        return Ok(());
    };
    if outcome.session_id.is_none() {
        if let Some(session) = value.get("sessionID").and_then(Value::as_str) {
            if !session.is_empty() {
                outcome.session_id = Some(session.to_string());
            }
        }
    }
    let event_type = value
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let part = value.get("part").unwrap_or(&Value::Null);
    match event_type {
        "text" => {
            let Some(text) = part.get("text").and_then(Value::as_str) else {
                return Ok(());
            };
            let part_id = part.get("id").and_then(Value::as_str).map(str::to_string);
            let (delta, separate) = match part_state {
                Some((id, previous)) if *id == part_id => {
                    let delta = text
                        .strip_prefix(previous.as_str())
                        .unwrap_or(text)
                        .to_string();
                    *previous = text.to_string();
                    (delta, false)
                }
                _ => {
                    let separate = !outcome.text.is_empty();
                    *part_state = Some((part_id, text.to_string()));
                    (text.to_string(), separate)
                }
            };
            if separate {
                outcome.text.push_str("\n\n");
                on_delta("\n\n")?;
            }
            if !delta.is_empty() {
                outcome.text.push_str(&delta);
                on_delta(&delta)?;
            }
        }
        "step_finish" => {
            if let Some(tokens) = part.get("tokens") {
                outcome.usage.input += tokens.get("input").and_then(Value::as_u64).unwrap_or(0);
                outcome.usage.output += tokens.get("output").and_then(Value::as_u64).unwrap_or(0);
                outcome.usage.reasoning +=
                    tokens.get("reasoning").and_then(Value::as_u64).unwrap_or(0);
            }
            outcome.usage.cost += part.get("cost").and_then(Value::as_f64).unwrap_or(0.0);
            if let Some(reason) = part.get("reason").and_then(Value::as_str) {
                outcome.finish_reason = match reason {
                    "length" => "length",
                    "content_filter" => "content_filter",
                    _ => "stop",
                }
                .to_string();
            }
        }
        "error" => {
            *error_event = Some(error_message(&value));
        }
        _ => {}
    }
    Ok(())
}

fn error_message(value: &Value) -> String {
    let message = value
        .get("error")
        .and_then(|error| {
            error
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| {
                    error
                        .get("data")
                        .and_then(|data| data.get("message"))
                        .and_then(Value::as_str)
                })
                .or_else(|| error.as_str())
                .map(str::to_string)
        })
        .or_else(|| {
            value
                .get("message")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| value.get("error").map(Value::to_string).unwrap_or_default());
    let message = if message.is_empty() {
        "opencode error".to_string()
    } else {
        message
    };
    message.chars().take(1000).collect()
}

fn kill_process_group(child: &mut Child, pid: u32) {
    #[cfg(unix)]
    {
        let _ = Command::new("kill")
            .args(["-s", "KILL", "--", &format!("-{pid}")])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
}

fn wait_until(child: &mut Child, pid: u32, deadline: Instant) -> Result<(ExitStatus, bool)> {
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok((status, false)),
            Ok(None) => {}
            Err(err) => return Err(Error::io("wait for opencode chat", err)),
        }
        if Instant::now() >= deadline {
            kill_process_group(child, pid);
            let status = child
                .wait()
                .map_err(|err| Error::io("wait for opencode chat", err))?;
            return Ok((status, true));
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn temp(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "harnesser-opencode-chat-{name}-{}-{}",
            std::process::id(),
            harnesser_core::util::now_unix()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn request(root: &Path, script: &Path, timeout: Duration) -> ChatRequest {
        let config_dir = root.join("config");
        fs::create_dir_all(&config_dir).unwrap();
        let workspace = root.join("work");
        fs::create_dir_all(&workspace).unwrap();
        fs::set_permissions(script, fs::Permissions::from_mode(0o755)).unwrap();
        ChatRequest {
            profile: "minimal".into(),
            config_dir,
            agent: Some("architect".into()),
            model: Some("local/qwen4-256k".into()),
            session: None,
            prompt: "hi".into(),
            workspace,
            timeout,
        }
    }

    #[test]
    fn streams_text_and_splits_parts() {
        let _guard = ENV_LOCK.lock().unwrap();
        let root = temp("events");
        let script = root.join("opencode");
        fs::write(
            &script,
            r#"#!/bin/sh
printf '%s\n' '{"type":"step_start","sessionID":"ses_test","part":{}}'
printf '%s\n' '{"type":"text","sessionID":"ses_test","part":{"id":"p1","text":"hello"}}'
printf '%s\n' '{"type":"text","sessionID":"ses_test","part":{"id":"p1","text":"hello world"}}'
printf '%s\n' '{"type":"text","sessionID":"ses_test","part":{"id":"p2","text":"done"}}'
printf '%s\n' '{"type":"step_finish","sessionID":"ses_test","part":{"reason":"stop","cost":0.25,"tokens":{"input":10,"output":2,"reasoning":1}}}'
"#,
        )
        .unwrap();
        let request = request(&root, &script, Duration::from_secs(5));
        std::env::set_var("HARNESSER_OPENCODE_BIN", &script);
        let mut deltas = Vec::new();
        let outcome = run(&request, &mut |delta| {
            deltas.push(delta.to_string());
            Ok(())
        })
        .unwrap();
        assert_eq!(outcome.text, "hello world\n\ndone");
        assert_eq!(outcome.session_id.as_deref(), Some("ses_test"));
        assert_eq!(outcome.usage.input, 10);
        assert_eq!(outcome.usage.output, 2);
        assert_eq!(outcome.usage.reasoning, 1);
        assert_eq!(outcome.usage.cost, 0.25);
        assert_eq!(outcome.finish_reason, "stop");
        assert_eq!(deltas, vec!["hello", " world", "\n\n", "done"]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn times_out_and_kills_the_process_group() {
        let _guard = ENV_LOCK.lock().unwrap();
        let root = temp("timeout");
        let script = root.join("opencode");
        fs::write(&script, "#!/bin/sh\nsleep 5\n").unwrap();
        let request = request(&root, &script, Duration::from_millis(150));
        std::env::set_var("HARNESSER_OPENCODE_BIN", &script);
        let started = Instant::now();
        let err = run(&request, &mut |_| Ok(())).unwrap_err();
        assert!(err.to_string().contains("timed out"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(2));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn reports_nonzero_exit_stderr() {
        let _guard = ENV_LOCK.lock().unwrap();
        let root = temp("failure");
        let script = root.join("opencode");
        fs::write(&script, "#!/bin/sh\necho 'model unavailable' >&2\nexit 1\n").unwrap();
        let request = request(&root, &script, Duration::from_secs(5));
        std::env::set_var("HARNESSER_OPENCODE_BIN", &script);
        let err = run(&request, &mut |_| Ok(())).unwrap_err();
        assert!(err.to_string().contains("model unavailable"), "{err}");
        let _ = fs::remove_dir_all(&root);
    }
}
