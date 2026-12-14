//! Measures the context a profile actually produces: applies the profile,
//! runs one trivial turn through it, and reads the assembled prompt's token
//! accounting from OpenCode.

use harnesser_core::ports::ApplyMode;
use harnesser_core::{Error, Result};
use serde_json::Value;
use std::fs::{self, File};
use std::path::Path;
use std::process::{Command, Stdio};

#[derive(serde::Serialize)]
pub struct Measurement {
    pub profile: String,
    pub measured_prompt: u64,
    pub parts: Vec<(String, u64)>,
}

fn session_id(stdout: &Path) -> Result<String> {
    let text = fs::read_to_string(stdout).map_err(|err| Error::io("read eval stdout", err))?;
    for line in text.lines() {
        if let Ok(value) = serde_json::from_str::<Value>(line) {
            if let Some(id) = value.get("sessionID").and_then(Value::as_str) {
                return Ok(id.to_string());
            }
        }
    }
    Err(Error::InvalidInput("no session in output".into()))
}

fn context(session: &str) -> Result<Value> {
    let output = Command::new("opencode")
        .args([
            "api",
            "get",
            &format!("/api/experimental/session/{session}/context/raw?includePrompt=true"),
        ])
        .output()
        .map_err(|err| Error::io("start opencode api", err))?;
    if !output.status.success() {
        return Err(Error::InvalidInput(format!(
            "opencode api failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let value: Value = serde_json::from_slice(&output.stdout)?;
    Ok(value.get("data").cloned().unwrap_or(value))
}

/// One trivial turn through the profile, then the token accounting.
pub fn measure(core: &harnesser_core::Core, profile: &str) -> Result<Measurement> {
    let dest = core.roots().generated_dir(core.harness_id(), profile);
    core.apply(profile, None, ApplyMode::Full)?;
    let work = std::env::temp_dir().join(format!("harnesser-context-{profile}"));
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&work).map_err(|err| Error::io("create work dir", err))?;
    let stdout_path = work.join("stdout.jsonl");
    let stderr_path = work.join("stderr.log");
    let program = std::env::var("HARNESSER_OPENCODE_BIN").unwrap_or_else(|_| "opencode".into());
    let mut command = Command::new(&program);
    command.current_dir(&work);
    command.args(["run", "--standalone", "--format", "json", "--archived"]);
    command.arg("Reply with exactly: OK");
    command.env("OPENCODE_CONFIG_DIR", &dest);
    command.env("OPENCODE_CONFIG", dest.join("overrides.json"));
    command.env("HARNESSER_PROFILE", profile);
    command.env_remove("OPENCODE_CONFIG_CONTENT");
    command.env_remove("OPENCODE_CLI_CONFIG_CONTENT");
    let stdout = File::create(&stdout_path).map_err(|err| Error::io("create stdout", err))?;
    let stderr = File::create(&stderr_path).map_err(|err| Error::io("create stderr", err))?;
    command.stdout(Stdio::from(stdout));
    command.stderr(Stdio::from(stderr));
    let status = command
        .status()
        .map_err(|err| Error::io("run opencode", err))?;
    if !status.success() {
        return Err(Error::InvalidInput(format!(
            "opencode exited with {status}; see {}",
            stderr_path.display()
        )));
    }
    let session = session_id(&stdout_path)?;
    let data = context(&session)?;
    let measured = data
        .get("measuredPrompt")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let mut parts = Vec::new();
    if let Some(list) = data.get("parts").and_then(Value::as_array) {
        for part in list {
            if let (Some(title), Some(tokens)) = (
                part.get("title").and_then(Value::as_str),
                part.get("tokens").and_then(Value::as_u64),
            ) {
                parts.push((title.to_string(), tokens));
            }
        }
    }
    Ok(Measurement {
        profile: profile.to_string(),
        measured_prompt: measured,
        parts,
    })
}

/// Saves the measurement so the TUI can show profile context sizes.
pub fn save(core: &harnesser_core::Core, measurement: &Measurement) {
    let dir = core.roots().state_dir.join("context");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    if let Ok(bytes) = serde_json::to_vec_pretty(measurement) {
        let _ = std::fs::write(dir.join(format!("{}.json", measurement.profile)), bytes);
    }
}

pub fn print(measurement: &Measurement) {
    println!(
        "{} · measured prompt: {} tokens",
        measurement.profile, measurement.measured_prompt
    );
    for (title, tokens) in &measurement.parts {
        println!("  {:>6}  {}", tokens, title);
    }
}
