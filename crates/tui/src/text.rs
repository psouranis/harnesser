//! Text measuring and small file and JSON helpers shared by the views.

use harnesser_core::{Error, Result};
use ratatui::text::Span;
use serde_json::{Map, Value};
use std::fs;
use std::path::{Path, PathBuf};

pub fn width(text: &str) -> usize {
    Span::raw(text).width()
}

fn char_width(ch: char) -> usize {
    if ch.is_ascii_graphic() || ch == ' ' {
        return 1;
    }
    width(ch.encode_utf8(&mut [0; 4]))
}

/// Shortens to `max` columns, ending in an ellipsis when something was cut.
pub fn cut(text: &str, max: usize) -> String {
    if width(text) <= max {
        return text.to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let next = char_width(ch);
        if used + next + 1 > max {
            break;
        }
        out.push(ch);
        used += next;
    }
    if max > 0 {
        out.truncate(out.trim_end().len());
        out.push('…');
    }
    out
}

/// The last `max` columns, for text being typed.
pub fn tail(text: &str, max: usize) -> String {
    let mut start = text.len();
    let mut used = 0;
    for (index, ch) in text.char_indices().rev() {
        used += char_width(ch);
        if used > max {
            break;
        }
        start = index;
    }
    text[start..].to_string()
}

pub fn wrap(text: &str, max: usize) -> Vec<String> {
    if max == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for paragraph in text.lines() {
        let mut line = String::new();
        let mut used = 0;
        for word in paragraph.split_whitespace() {
            let size = width(word);
            if used > 0 && used + 1 + size > max {
                out.push(std::mem::take(&mut line));
                used = 0;
            }
            if used > 0 {
                line.push(' ');
                used += 1;
            }
            let start = line.len();
            for ch in word.chars() {
                let next = char_width(ch);
                if used + next > max {
                    // Break long paths and model names after a separator.
                    let split = line[start.min(line.len())..]
                        .rfind(['/', '-', '_', '.', ','])
                        .map_or(line.len(), |at| start.min(line.len()) + at + 1);
                    let rest = line.split_off(split);
                    out.push(std::mem::replace(&mut line, rest));
                    used = width(&line);
                }
                line.push(ch);
                used += next;
            }
        }
        out.push(line);
    }
    out
}

/// Wraps without touching spacing, for source code and prompts.
pub fn fold(text: &str, max: usize) -> Vec<String> {
    let text = text.replace('\t', "    ");
    let mut out = Vec::new();
    let mut line = String::new();
    let mut used = 0;
    for ch in text.chars().filter(|ch| !ch.is_control()) {
        let next = char_width(ch);
        if used + next > max.max(2) {
            out.push(std::mem::take(&mut line));
            used = 0;
        }
        line.push(ch);
        used += next;
    }
    out.push(line);
    out
}

pub fn thousands(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::new();
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

pub fn short_number(value: u64) -> String {
    if value >= 1000 {
        format!("{:.1}k", value as f64 / 1000.0)
    } else {
        value.to_string()
    }
}

pub fn ago(then: u64, now: u64) -> String {
    match now.saturating_sub(then) {
        0..=59 => "just now".to_string(),
        age @ 60..=3599 => format!("{}m ago", age / 60),
        age @ 3600..=86_399 => format!("{}h ago", age / 3600),
        age => format!("{}d ago", age / 86_400),
    }
}

/// A path on one line: home becomes `~`, and the middle goes first when it
/// does not fit, because the end is what identifies a file.
pub fn short_path(path: &Path, home: &Path, max: usize) -> String {
    let full = match path.strip_prefix(home) {
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    };
    if width(&full) <= max {
        return full;
    }
    let mut parts: Vec<&str> = full.split('/').collect();
    let mut end = parts.pop().unwrap_or_default().to_string();
    while let Some(part) = parts.pop() {
        if width(&end) + width(part) + 3 > max {
            break;
        }
        end = format!("{part}/{end}");
    }
    cut(&format!("…/{end}"), max)
}

pub fn source_files(path: &Path) -> Vec<PathBuf> {
    if path.is_file() {
        return if is_source_file(path) {
            vec![path.to_path_buf()]
        } else {
            Vec::new()
        };
    }
    let mut files = Vec::new();
    collect_sources(path, 0, &mut files);
    files.sort_by(|left, right| {
        source_rank(left)
            .cmp(&source_rank(right))
            .then_with(|| left.cmp(right))
    });
    files.truncate(80);
    files
}

fn collect_sources(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 2 || out.len() >= 80 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.')
            || matches!(name.as_str(), "node_modules" | "target" | "dist" | ".git")
        {
            continue;
        }
        if path.is_dir() {
            collect_sources(&path, depth + 1, out);
        } else if is_source_file(&path) {
            out.push(path);
        }
    }
}

fn is_source_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    if lower.starts_with(".env")
        || lower.ends_with(".pem")
        || lower.ends_with(".key")
        || lower.contains("secret")
        || lower.contains("token")
        || lower.contains("password")
        || lower.contains("credential")
    {
        return false;
    }
    matches!(
        path.extension().and_then(|ext| ext.to_str()),
        Some(
            "rs" | "ts"
                | "tsx"
                | "js"
                | "jsx"
                | "mjs"
                | "cjs"
                | "py"
                | "go"
                | "sh"
                | "bash"
                | "zsh"
                | "md"
                | "toml"
                | "css"
                | "html"
                | "txt"
        )
    )
}

fn is_secret(key: &str) -> bool {
    const WORDS: &[&str] = &[
        "password",
        "passphrase",
        "secret",
        "token",
        "apikey",
        "authorization",
        "bearer",
        "cookie",
        "credential",
        "private",
    ];
    let key: String = key
        .chars()
        .filter(|ch| !matches!(ch, '-' | '_' | '.' | ' '))
        .collect::<String>()
        .to_ascii_lowercase();
    WORDS.iter().any(|word| key.contains(word))
}

/// Hides secrets in config values. Headers and environment variables hold
/// them under any name, so those are hidden whole.
pub fn mask_json(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, item) in map {
                // `reserved_tokens: 2000` is a limit, not a token.
                let limit = key.to_ascii_lowercase().ends_with("tokens") && item.is_number();
                if matches!(key.as_str(), "headers" | "environment" | "env") {
                    hide(item);
                } else if is_secret(key) && !limit && !item.is_boolean() {
                    *item = Value::String("***".to_string());
                } else {
                    mask_json(item);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(mask_json),
        Value::String(text) => *text = mask_url(text),
        _ => {}
    }
}

fn hide(value: &mut Value) {
    match value {
        Value::Object(map) => map.values_mut().for_each(hide),
        Value::Array(items) => items.iter_mut().for_each(hide),
        value => *value = Value::String("***".to_string()),
    }
}

/// Drops the login and the query from URLs; either can carry a key.
fn mask_url(text: &str) -> String {
    text.split(' ').map(mask_word).collect::<Vec<_>>().join(" ")
}

fn mask_word(text: &str) -> String {
    let Some((scheme, rest)) = text.split_once("://") else {
        return text.to_string();
    };
    let (rest, query) = match rest.split_once('?') {
        Some((rest, _)) => (rest, "?***"),
        None => (rest, ""),
    };
    let host = rest.find('/').unwrap_or(rest.len());
    let rest = match rest[..host].rfind('@') {
        Some(at) => format!("***{}", &rest[at..]),
        None => rest.to_string(),
    };
    format!("{scheme}://{rest}{query}")
}

pub fn masked(key: &str, value: &Value) -> Value {
    let mut wrapped = serde_json::json!({ key: value });
    mask_json(&mut wrapped);
    wrapped[key].take()
}

pub fn holds_secret(key: &str, value: &Value) -> bool {
    masked(key, value) != *value
}

/// Where an overlay asset came from. Inline MCP configs show only their
/// address or program, because arguments can hold keys too.
pub fn safe_source(spec: &str) -> String {
    if !spec.trim_start().starts_with('{') {
        return mask_url(spec);
    }
    let config: Value = serde_json::from_str(spec).unwrap_or_default();
    let program = match config.get("command") {
        Some(Value::Array(words)) => words.first().and_then(Value::as_str),
        Some(Value::String(line)) => line.split_whitespace().next(),
        _ => None,
    };
    match (config.get("url").and_then(Value::as_str), program) {
        (Some(url), _) => format!("inline config for {}", mask_url(url)),
        (None, Some(program)) => format!("inline config running {program}"),
        _ => "inline config".to_string(),
    }
}

pub fn expand_home(path: &Path) -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let raw = path
        .to_string_lossy()
        .replace("{env:HOME}", &home.to_string_lossy());
    if let Some(rest) = raw.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(raw)
    }
}

pub fn plugin_code_file(item: &harnesser_core::domain::Item) -> Option<PathBuf> {
    let dir = match &item.path {
        Some(path) if path.is_file() => return Some(path.clone()),
        Some(path) => path.clone(),
        None => harnesser_opencode::packages::find(&item.name)?.dir,
    };
    let candidates = [
        "plugin.js",
        "index.js",
        "index.ts",
        "server.js",
        "index.mjs",
    ];
    for name in candidates {
        let path = dir.join(name);
        if path.is_file() {
            return Some(path);
        }
    }
    for sub in [".opencode/plugins", "."] {
        if let Ok(entries) = std::fs::read_dir(dir.join(sub)) {
            for entry in entries.flatten() {
                let path = entry.path();
                if matches!(
                    path.extension().and_then(|value| value.to_str()),
                    Some("js" | "mjs" | "ts")
                ) {
                    return Some(path);
                }
            }
        }
    }
    None
}

fn source_rank(path: &Path) -> u8 {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if name == "readme.md" {
        0
    } else if matches!(
        name.as_str(),
        "index.ts" | "index.js" | "main.rs" | "main.py" | "plugin.js" | "server.js" | "tui.tsx"
    ) {
        1
    } else {
        2
    }
}

pub fn edit_path(path: &Path) -> Result<()> {
    let editor = std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_else(|_| "vi".to_string());
    let mut parts = editor.split_whitespace();
    let program = parts.next().unwrap_or("vi");
    let status = std::process::Command::new(program)
        .args(parts)
        .arg(path)
        .status()
        .map_err(|err| Error::io(format!("start editor {editor}"), err))?;
    if status.success() {
        Ok(())
    } else {
        Err(Error::InvalidInput(format!(
            "editor {editor} exited with {}",
            status.code().unwrap_or(1)
        )))
    }
}

pub fn lookup<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    key.split('.').try_fold(value, |at, part| at.get(part))
}

/// Sets `a.b.c`, creating objects on the way.
pub fn set_path(
    map: &mut Map<String, Value>,
    key: &str,
    value: Value,
) -> std::result::Result<(), String> {
    let mut parts: Vec<&str> = key.split('.').filter(|part| !part.is_empty()).collect();
    let Some(last) = parts.pop() else {
        return Err("Enter a name first.".to_string());
    };
    let mut at = map;
    for part in parts {
        let entry = at
            .entry(part.to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        let Value::Object(next) = entry else {
            return Err(format!("{part} already holds a single value."));
        };
        at = next;
    }
    at.insert(last.to_string(), value);
    Ok(())
}

/// JSON when it parses, plain text otherwise.
pub fn parse_value(raw: &str) -> Value {
    serde_json::from_str(raw.trim()).unwrap_or_else(|_| Value::String(raw.trim().to_string()))
}

/// One line for lists: what an object holds, without its JSON.
pub fn brief(value: &Value) -> String {
    match value {
        Value::Object(map) => map
            .iter()
            .map(|(key, value)| format!("{key} {}", brief(value)))
            .collect::<Vec<_>>()
            .join(", "),
        Value::Array(list) if list.len() == 1 => "1 entry".to_string(),
        Value::Array(list) => format!("{} entries", list.len()),
        value => show_value(value).replace('\n', " "),
    }
}

pub fn show_value(value: &Value) -> String {
    match value {
        Value::Bool(true) => "on".to_string(),
        Value::Bool(false) => "off".to_string(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cut_and_tail_respect_wide_characters() {
        assert_eq!(cut("caveman", 7), "caveman");
        assert_eq!(cut("caveman-review", 8), "caveman…");
        assert!(width(&cut("文言文 register", 5)) <= 5);
        assert_eq!(tail("abcdef", 3), "def");
        assert!(width(&tail("a文言文", 5)) <= 5);
    }

    #[test]
    fn wrap_keeps_words_and_breaks_long_tokens() {
        let lines = wrap("path compiled into OpenCode press v", 12);
        assert!(lines.iter().all(|line| width(line) <= 12), "{lines:?}");
        assert!(lines.iter().any(|line| line.contains("OpenCode")));
        let long = wrap(&"x".repeat(45), 10);
        let sizes: Vec<usize> = long.iter().map(|line| line.len()).collect();
        assert_eq!(sizes, [10, 10, 10, 10, 5]);
        assert_eq!(wrap("one\n\ntwo", 20), ["one", "", "two"]);
        assert_eq!(
            wrap("opencode-go/deepseek-v4.1-flash", 29),
            ["opencode-go/deepseek-v4.1-", "flash"]
        );
    }

    #[test]
    fn fold_keeps_indentation() {
        assert_eq!(fold("\tlet x", 20), ["    let x"]);
        assert_eq!(fold("abcdef", 4), ["abcd", "ef"]);
        assert_eq!(fold("", 4), [""]);
    }

    #[test]
    fn numbers_ages_and_paths_read_well() {
        assert_eq!(thousands(7479), "7,479");
        assert_eq!(thousands(823), "823");
        assert_eq!(thousands(1_234_567), "1,234,567");
        assert_eq!(short_number(12_983), "13.0k");
        assert_eq!(ago(100, 100 + 2 * 86_400), "2d ago");
        let home = Path::new("/home/me");
        let path = Path::new("/home/me/.harnesser/catalog/agents/coder.md");
        assert_eq!(
            short_path(path, home, 60),
            "~/.harnesser/catalog/agents/coder.md"
        );
        assert_eq!(short_path(path, home, 20), "…/agents/coder.md");
    }

    #[test]
    fn nested_settings_are_set_and_conflicts_reported() {
        let mut map = Map::new();
        set_path(&mut map, "tool_output.max_lines", parse_value("1200")).unwrap();
        assert_eq!(map["tool_output"]["max_lines"], 1200);
        set_path(&mut map, "model", parse_value("local/qwen4")).unwrap();
        assert_eq!(map["model"], "local/qwen4");
        assert!(set_path(&mut map, "model.x", Value::Null).is_err());
        assert!(set_path(&mut map, " ".trim(), Value::Null).is_err());
    }

    #[test]
    fn secrets_are_hidden_wherever_they_sit() {
        let mut config = serde_json::json!({
            "mcp": { "servers": { "a": {
                "url": "https://me:pw1@host.dev/mcp?key=pw2",
                "headers": { "Authorization": "Bearer pw3", "X-Custom": "pw4" },
                "environment": { "ANYTHING": "pw5" },
            } } },
            "x-api-key": "pw6",
            "compaction": { "reserved_tokens": 2000 },
            "model": "local/qwen4",
            "note": "see https://me:pw0@host.dev/a for more",
        });
        mask_json(&mut config);
        let shown = config.to_string();
        assert!(!shown.contains("pw"), "{shown}");
        for kept in ["host.dev/mcp", "2000", "local/qwen4", "Authorization"] {
            assert!(shown.contains(kept), "{kept} in {shown}");
        }
        let spec = r#"{"type":"local","command":["npx","--key","pw7"],"environment":{"A":"pw8"}}"#;
        assert_eq!(safe_source(spec), "inline config running npx");
        assert_eq!(safe_source("{ broken pw9"), "inline config");
        assert_eq!(safe_source("github:me/repo#main"), "github:me/repo#main");
        assert!(holds_secret("api_key", &Value::String("pw".into())));
        assert!(!holds_secret("model", &Value::String("a/b".into())));
    }

    #[test]
    fn source_files_skip_secrets_and_prefer_readme() {
        let temp = std::env::temp_dir().join(format!("harnesser-source-{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp);
        fs::create_dir_all(&temp).unwrap();
        fs::write(temp.join("index.ts"), "export const x = 1\n").unwrap();
        fs::write(temp.join("README.md"), "# plugin\n").unwrap();
        fs::write(temp.join(".env"), "TOKEN=secret\n").unwrap();
        let files = source_files(&temp);
        assert!(files[0].ends_with("README.md"));
        assert!(files.iter().any(|path| path.ends_with("index.ts")));
        assert!(!files.iter().any(|path| path.ends_with(".env")));
        let _ = fs::remove_dir_all(&temp);
    }
}
