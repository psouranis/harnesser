//! Builtin tool implementations: read from a local clone of the upstream
//! source (anomalyco/opencode) that the user opts into cloning.

use std::process::Command;

fn files(id: &str) -> Vec<&'static str> {
    match id {
        "edit" => vec![
            "packages/core/src/file-mutation.ts",
            "packages/core/src/file-write.ts",
        ],
        "write" => vec!["packages/core/src/file-write.ts"],
        "shell" => vec!["packages/core/src/shell.ts"],
        "read" => vec!["packages/core/src/tool/read-filesystem.ts"],
        "glob" | "grep" => vec!["packages/core/src/tool/search.ts"],
        _ => vec!["packages/core/src/tool.ts"],
    }
}

/// Clone destination: a temp directory, wiped on reboot — the source is
/// disposable and re-cloned on demand.
pub fn clone_dir() -> std::path::PathBuf {
    std::env::temp_dir().join("opencode-src")
}

pub fn has_clone() -> bool {
    clone_dir().join(".git").is_dir()
}

/// Shallow clone with live progress; `progress` receives the latest git
/// line, `cancel` aborts by killing the child.
pub fn clone_upstream_with(
    progress: &mut dyn FnMut(String),
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<String, String> {
    use std::io::Read;
    use std::sync::atomic::Ordering;
    let dir = clone_dir();
    if has_clone() {
        return Ok(format!("existing clone at {}", dir.display()));
    }
    if let Some(parent) = dir.parent() {
        std::fs::create_dir_all(parent).map_err(|err| format!("mkdir: {err}"))?;
    }
    let mut child = Command::new("git")
        .args([
            "clone",
            "--depth",
            "1",
            "--progress",
            "https://github.com/anomalyco/opencode",
            &dir.to_string_lossy(),
        ])
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|err| format!("git: {err}"))?;
    let stderr = child.stderr.take().ok_or("no git output")?;
    let mut reader = std::io::BufReader::new(stderr);
    // git writes progress with \r (no \n), so split on both.
    let mut segment = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("clone cancelled".to_string());
        }
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(bytes) => {
                for &byte in &chunk[..bytes] {
                    if byte == b'\r' || byte == b'\n' {
                        if !segment.is_empty() {
                            let text = String::from_utf8_lossy(&segment).trim().to_string();
                            if !text.is_empty() {
                                progress(text);
                            }
                            segment.clear();
                        }
                    } else {
                        segment.push(byte);
                    }
                }
            }
            Err(err) => return Err(format!("git output: {err}")),
        }
    }
    let status = child.wait().map_err(|err| format!("git: {err}"))?;
    if !status.success() {
        return Err(format!("clone failed ({})", status));
    }
    Ok(format!("cloned into {}", dir.display()))
}

/// Shallow clone of the upstream source into `clone_dir()`; reuses it if it
/// already exists.
pub fn clone_upstream() -> Result<String, String> {
    let dir = clone_dir();
    if has_clone() {
        return Ok(format!("existing clone at {}", dir.display()));
    }
    if let Some(parent) = dir.parent() {
        std::fs::create_dir_all(parent).map_err(|err| format!("mkdir: {err}"))?;
    }
    let output = Command::new("git")
        .args([
            "clone",
            "--depth",
            "1",
            "https://github.com/anomalyco/opencode",
            &dir.to_string_lossy(),
        ])
        .output()
        .map_err(|err| format!("git: {err}"))?;
    if !output.status.success() {
        return Err(format!(
            "clone failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(format!("cloned into {}", dir.display()))
}

/// Deletes the local clone, if any.
pub fn delete_clone() -> Result<String, String> {
    let dir = clone_dir();
    if !dir.exists() {
        return Ok(format!("no clone at {}", dir.display()));
    }
    std::fs::remove_dir_all(&dir).map_err(|err| format!("delete: {err}"))?;
    Ok(format!("deleted {}", dir.display()))
}

/// Reads the mapped implementation files from a local clone.
pub fn read_local(id: &str) -> Result<String, String> {
    let base = clone_dir();
    let mut out = String::new();
    for path in files(id) {
        let full = base.join(path);
        let body =
            std::fs::read_to_string(&full).map_err(|err| format!("{}: {err}", full.display()))?;
        out.push_str(&format!("==> {path}\n\n{body}\n\n"));
    }
    Ok(out)
}

fn fetch_file(path: &str) -> Result<String, String> {
    let output = Command::new("curl")
        .args([
            "-sf",
            "--max-time",
            "10",
            &format!("https://raw.githubusercontent.com/anomalyco/opencode/HEAD/{path}"),
        ])
        .output()
        .map_err(|err| format!("curl: {err}"))?;
    if !output.status.success() {
        return Err(format!("curl failed for {path}"));
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

/// The tool's implementation sources, concatenated with file headers.
pub fn fetch(id: &str) -> Result<String, String> {
    let mut out = String::new();
    for path in files(id) {
        let body = fetch_file(path)?;
        out.push_str(&format!("==> {path}\n\n"));
        out.push_str(&body);
        out.push_str("\n\n");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_map_covers_known_tools() {
        assert_eq!(files("edit")[0], "packages/core/src/file-mutation.ts");
        assert_eq!(files("shell")[0], "packages/core/src/shell.ts");
        assert_eq!(files("unknown-tool")[0], "packages/core/src/tool.ts");
    }
}
