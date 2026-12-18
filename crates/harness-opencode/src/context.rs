//! Measures the context a profile actually produces: applies the profile,
//! runs one trivial turn through it, and reads the assembled prompt's token
//! accounting from OpenCode.

use harnesser_core::domain::Disabled;
use harnesser_core::ports::ApplyMode;
use harnesser_core::{Error, Result};
use serde_json::Value;
use std::fs::{self, File};
use std::path::Path;
use std::process::{Command, Stdio};

#[derive(Clone, Debug, Default, serde::Deserialize, serde::Serialize)]
pub struct Measurement {
    pub profile: String,
    pub measured_prompt: u64,
    #[serde(default)]
    pub parts: Vec<(String, u64)>,
    /// Unix seconds. Zero in files written before this was recorded.
    #[serde(default)]
    pub measured_at: u64,
    /// What the profile had switched off when it was measured, so later
    /// changes can be estimated against the right baseline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disabled: Option<Disabled>,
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
    let disabled = core.profile(profile)?.disabled;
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
    command.stdin(Stdio::null());
    command.arg("Reply with exactly: OK");
    command.env("OPENCODE_CONFIG_DIR", &dest);
    command.env("OPENCODE_CONFIG", dest.join("overrides.json"));
    command.env("HARNESSER_PROFILE", profile);
    command.env(crate::tags::NO_TAG, "1");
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
        .filter(|tokens| *tokens > 0)
        .ok_or_else(|| Error::InvalidInput("opencode reported no prompt size".into()))?;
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
        measured_at: harnesser_core::util::now_unix(),
        disabled: Some(disabled),
    })
}

fn path(core: &harnesser_core::Core, profile: &str) -> std::path::PathBuf {
    core.roots()
        .state_dir
        .join("context")
        .join(format!("{profile}.json"))
}

/// Saves the measurement so the TUI can show profile context sizes.
pub fn save(core: &harnesser_core::Core, measurement: &Measurement) -> Result<()> {
    let mut bytes = serde_json::to_vec_pretty(measurement)?;
    bytes.push(b'\n');
    harnesser_core::util::atomic_write(&path(core, &measurement.profile), &bytes, 0o644)
}

/// The last saved measurement, if the profile was ever measured.
pub fn load(core: &harnesser_core::Core, profile: &str) -> Option<Measurement> {
    let path = path(core, profile);
    let mut found: Measurement = serde_json::from_slice(&fs::read(&path).ok()?).ok()?;
    if found.measured_at == 0 {
        found.measured_at = fs::metadata(&path)
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|age| age.as_secs())
            .unwrap_or(0);
    }
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_measurements_written_before_the_snapshot_existed() {
        let home = std::env::temp_dir().join(format!("harn-context-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        let core = harnesser_core::Core::new(
            harnesser_core::Roots::for_home(&home),
            Box::new(crate::OpenCodeHarness),
        );
        assert!(load(&core, "lean").is_none());
        let dir = core.roots().state_dir.join("context");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("lean.json"),
            r#"{"profile":"lean","measured_prompt":900,"parts":[["skill-guidance",300]]}"#,
        )
        .unwrap();
        let old = load(&core, "lean").unwrap();
        assert_eq!(old.measured_prompt, 900);
        assert!(old.disabled.is_none());
        assert!(old.measured_at > 0, "falls back to the file time");

        let fresh = Measurement {
            profile: "lean".into(),
            measured_prompt: 10,
            parts: vec![],
            measured_at: 42,
            disabled: Some(Disabled::default()),
        };
        save(&core, &fresh).unwrap();
        let read = load(&core, "lean").unwrap();
        assert_eq!(read.measured_at, 42);
        assert!(read.disabled.is_some());
        let _ = fs::remove_dir_all(&home);
    }
}
