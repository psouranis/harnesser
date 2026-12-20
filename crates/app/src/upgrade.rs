//! `harn upgrade`: replace the current binary with a GitHub Release build.

use harnesser_core::{Error, Result};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

const REPO: &str = "psouranis/harnesser";
const ARCHIVE: &str = "harn-x86_64-unknown-linux-musl.tar.gz";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Options {
    check: bool,
    force: bool,
    version: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Report {
    pub current: String,
    pub target: String,
    pub updated: bool,
    pub check: bool,
    pub path: PathBuf,
    pub message: String,
}

pub fn run(args: &[String]) -> Result<Report> {
    let options = parse_args(args)?;
    let current = env!("CARGO_PKG_VERSION").to_string();
    let target = match &options.version {
        Some(tag) => tag.clone(),
        None => latest_tag()?,
    };
    let path = env::current_exe().map_err(|err| Error::io("resolve current executable", err))?;
    let mut report = Report {
        current: current.clone(),
        target: target.clone(),
        updated: false,
        check: options.check,
        path: path.clone(),
        message: String::new(),
    };

    if options.check {
        report.message = if compare_versions(&target, &current) == Ordering::Greater {
            format!("update available: harn {current} -> {target}")
        } else {
            format!("harn {current} is up to date ({target})")
        };
        return Ok(report);
    }

    match compare_versions(&target, &current) {
        Ordering::Greater => {}
        Ordering::Equal if !options.force => {
            report.message = format!("harn {current} is already up to date ({target})");
            return Ok(report);
        }
        Ordering::Less if !options.force => {
            return Err(Error::InvalidInput(format!(
                "harn {current} is newer than {target}; pass --force to downgrade"
            )));
        }
        _ => {}
    }
    if homebrew_managed(&path) {
        return Err(Error::InvalidInput(format!(
            "harn at {} came from Homebrew, which no longer ships harn; run `brew uninstall harn`, then install with https://raw.githubusercontent.com/psouranis/harnesser/main/install.sh",
            path.display()
        )));
    }
    ensure_supported_platform()?;

    let temp = TempDir::new()?;
    let base = format!("https://github.com/{REPO}/releases/download/{target}");
    let archive_path = temp.path.join(ARCHIVE);
    let checksum_path = temp.path.join(format!("{ARCHIVE}.sha256"));
    download(&format!("{base}/{ARCHIVE}"), &archive_path)?;
    download(&format!("{base}/{ARCHIVE}.sha256"), &checksum_path)?;
    let checksum_name = format!("{ARCHIVE}.sha256");
    run_checked("sha256sum", &["-c", &checksum_name], Some(&temp.path))?;
    let archive_arg = archive_path.to_string_lossy().to_string();
    let temp_arg = temp.path.to_string_lossy().to_string();
    run_checked("tar", &["-xzf", &archive_arg, "-C", &temp_arg], None)?;
    let downloaded = temp.path.join("harn");
    if !downloaded.is_file() {
        return Err(Error::InvalidInput(
            "release archive did not contain a harn binary".to_string(),
        ));
    }
    fs::set_permissions(&downloaded, fs::Permissions::from_mode(0o755))
        .map_err(|err| Error::io(format!("chmod {}", downloaded.display()), err))?;
    let smoke = Command::new(&downloaded)
        .arg("version")
        .output()
        .map_err(|err| Error::io("run downloaded harn", err))?;
    if !smoke.status.success() {
        return Err(Error::InvalidInput(
            "downloaded harn failed its self-check".to_string(),
        ));
    }
    install_binary(&downloaded, &path)?;
    report.updated = true;
    report.message = if current == target.trim_start_matches('v') {
        format!("reinstalled harn {target} at {}", path.display())
    } else {
        format!("upgraded harn {current} -> {target} at {}", path.display())
    };
    Ok(report)
}

fn parse_args(args: &[String]) -> Result<Options> {
    let mut options = Options::default();
    let mut index = 0;
    while index < args.len() {
        let arg = args[index].as_str();
        match arg {
            "--check" => options.check = true,
            "--force" => options.force = true,
            "--json" => {}
            "--version" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    return Err(Error::InvalidInput(
                        "--version requires a release tag".to_string(),
                    ));
                };
                options.version = parse_version_value(value)?;
            }
            value if value.starts_with("--version=") => {
                options.version = parse_version_value(&value["--version=".len()..])?;
            }
            value if value.starts_with("--") => {
                return Err(Error::InvalidInput(format!(
                    "unknown upgrade flag {value:?}"
                )));
            }
            value => {
                if options.version.is_some() {
                    return Err(Error::InvalidInput(format!(
                        "unexpected extra argument {value:?}"
                    )));
                }
                options.version = parse_version_value(value)?;
            }
        }
        index += 1;
    }
    Ok(options)
}

fn parse_version_value(raw: &str) -> Result<Option<String>> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("latest") {
        return Ok(None);
    }
    Ok(Some(normalize_tag(trimmed)?))
}

fn normalize_tag(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    let body = trimmed.trim_start_matches(['v', 'V']);
    if body.is_empty()
        || !body.chars().next().is_some_and(|ch| ch.is_ascii_digit())
        || !body
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '+'))
    {
        return Err(Error::InvalidInput(format!(
            "invalid release tag {raw:?}; use vX.Y.Z"
        )));
    }
    Ok(format!("v{body}"))
}

fn version_key(raw: &str) -> ([u64; 3], u8) {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    let (core, prerelease) = match trimmed.find(['-', '+']) {
        Some(index) => (&trimmed[..index], true),
        None => (trimmed, false),
    };
    let mut parts = [0u64; 3];
    for (slot, part) in parts.iter_mut().zip(core.split('.')) {
        *slot = part.parse().unwrap_or(0);
    }
    (parts, if prerelease { 0 } else { 1 })
}

fn compare_versions(left: &str, right: &str) -> Ordering {
    version_key(left).cmp(&version_key(right))
}

fn latest_tag() -> Result<String> {
    let url = format!("https://github.com/{REPO}/releases/latest");
    let output = run_checked(
        "curl",
        &["-fsSL", "-o", "/dev/null", "-w", "%{url_effective}", &url],
        None,
    )?;
    let effective = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let Some(tag) = effective.rsplit("/tag/").next() else {
        return Err(Error::InvalidInput(format!(
            "could not resolve the latest release from {effective:?}"
        )));
    };
    if effective == tag || tag.is_empty() {
        return Err(Error::InvalidInput(format!(
            "could not resolve the latest release from {effective:?}"
        )));
    }
    normalize_tag(tag)
}

fn ensure_supported_platform() -> Result<()> {
    if env::consts::OS == "linux" && env::consts::ARCH == "x86_64" {
        Ok(())
    } else {
        Err(Error::InvalidInput(format!(
            "harn upgrade supports Linux x86_64 releases only (this is {} {})",
            env::consts::OS,
            env::consts::ARCH
        )))
    }
}

fn homebrew_managed(path: &Path) -> bool {
    let text = path.to_string_lossy();
    text.contains("/Cellar/") || text.contains("/homebrew/") || text.contains("/linuxbrew/")
}

fn download(url: &str, destination: &Path) -> Result<()> {
    let destination = destination.to_string_lossy().to_string();
    run_checked(
        "curl",
        &["-fsSL", "--retry", "2", url, "-o", &destination],
        None,
    )?;
    Ok(())
}

fn run_checked(program: &str, args: &[&str], cwd: Option<&Path>) -> Result<std::process::Output> {
    let mut command = Command::new(program);
    command.args(args);
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    let output = command.output().map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            Error::InvalidInput(format!("missing required tool: {program}"))
        } else {
            Error::io(format!("run {program}"), err)
        }
    })?;
    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = format!("{}{}", stdout.trim(), stderr.trim());
        let detail = if detail.is_empty() {
            format!("exit status {}", output.status)
        } else {
            detail
        };
        return Err(Error::InvalidInput(format!(
            "{program} failed: {}",
            truncate(&detail, 400)
        )));
    }
    Ok(output)
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    format!(
        "{}…",
        text.chars().take(max.saturating_sub(1)).collect::<String>()
    )
}

fn install_binary(source: &Path, destination: &Path) -> Result<()> {
    let parent = destination.parent().ok_or_else(|| {
        Error::InvalidInput(format!(
            "executable path has no parent: {}",
            destination.display()
        ))
    })?;
    let name = destination
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("harn");
    let staged = parent.join(format!(".{name}.upgrade.{}", std::process::id()));
    let result = (|| -> Result<()> {
        fs::copy(source, &staged).map_err(|err| replace_error(&staged, err))?;
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o755))
            .map_err(|err| replace_error(&staged, err))?;
        fs::rename(&staged, destination).map_err(|err| replace_error(destination, err))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&staged);
    }
    result
}

fn replace_error(path: &Path, err: std::io::Error) -> Error {
    if err.kind() == std::io::ErrorKind::PermissionDenied {
        Error::InvalidInput(format!(
            "cannot write {}: {err}; check permissions or reinstall with install.sh",
            path.display()
        ))
    } else {
        Error::io(format!("write {}", path.display()), err)
    }
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new() -> Result<Self> {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let path = env::temp_dir().join(format!("harn-upgrade-{}-{stamp}", std::process::id()));
        fs::create_dir_all(&path)
            .map_err(|err| Error::io(format!("create {}", path.display()), err))?;
        Ok(Self { path })
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_release_tags() {
        assert_eq!(normalize_tag("0.2.0").unwrap(), "v0.2.0");
        assert_eq!(normalize_tag("v0.2.0").unwrap(), "v0.2.0");
        assert_eq!(normalize_tag("V1.2.3-rc1").unwrap(), "v1.2.3-rc1");
        assert!(normalize_tag("").is_err());
        assert!(normalize_tag("../bad").is_err());
    }

    #[test]
    fn compares_versions() {
        assert_eq!(compare_versions("v0.2.0", "0.1.0"), Ordering::Greater);
        assert_eq!(compare_versions("0.1.0", "v0.1.0"), Ordering::Equal);
        assert_eq!(compare_versions("v0.1.0", "0.2.0"), Ordering::Less);
        assert_eq!(compare_versions("v0.1.0-rc1", "0.1.0"), Ordering::Less);
    }

    #[test]
    fn parses_upgrade_flags() {
        let args: Vec<String> = ["--check", "--force", "--version", "0.2.0", "--json"]
            .into_iter()
            .map(str::to_string)
            .collect();
        let options = parse_args(&args).unwrap();
        assert!(options.check);
        assert!(options.force);
        assert_eq!(options.version.as_deref(), Some("v0.2.0"));

        let args: Vec<String> = ["--version=latest"]
            .into_iter()
            .map(str::to_string)
            .collect();
        let options = parse_args(&args).unwrap();
        assert_eq!(options.version, None);

        let args: Vec<String> = ["--bogus"].into_iter().map(str::to_string).collect();
        assert!(parse_args(&args).is_err());
    }

    #[test]
    fn detects_homebrew_managed_paths() {
        assert!(homebrew_managed(Path::new(
            "/home/linuxbrew/.linuxbrew/Cellar/harn/0.1.0/bin/harn"
        )));
        assert!(homebrew_managed(Path::new(
            "/opt/homebrew/Cellar/harn/0.1.0/bin/harn"
        )));
        assert!(!homebrew_managed(Path::new("/home/me/.local/bin/harn")));
    }
}
