//! Hides secrets in text and config values before they reach a screen.

use serde_json::Value;

pub fn is_secret(key: &str) -> bool {
    const WORDS: &[&str] = &[
        "password",
        "passwd",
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

/// Drops the login and the query from URLs; either can carry a key.
pub fn urls(text: &str) -> String {
    text.split_inclusive(char::is_whitespace)
        .map(|word| {
            let bare = word.trim_end();
            url(bare) + &word[bare.len()..]
        })
        .collect()
}

fn url(text: &str) -> String {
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

/// Splits at spaces outside quotes. An open quote runs to the end.
fn words(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut start, mut quote) = (None, None);
    for (at, ch) in text.char_indices() {
        if quote.is_none() && ch.is_whitespace() {
            if let Some(start) = start.take() {
                out.push(&text[start..at]);
            }
            continue;
        }
        start.get_or_insert(at);
        if quote == Some(ch) {
            quote = None;
        } else if quote.is_none() && matches!(ch, '"' | '\'') {
            quote = Some(ch);
        }
    }
    out.extend(start.map(|start| &text[start..]));
    out
}

/// Names that hold secrets in commands, where `API_KEY=` and `PASS=` are
/// common. Too broad for config files, which have harmless `key` fields.
fn is_secret_name(name: &str) -> bool {
    const ENDS: &[&str] = &["key", "pass", "pwd", "tok", "auth", "pat"];
    let name = name.trim_matches(|ch: char| !ch.is_ascii_alphanumeric());
    let lower = name.to_ascii_lowercase();
    is_secret(name)
        || ENDS.iter().any(|end| {
            lower
                .strip_suffix(end)
                .is_some_and(|rest| rest.is_empty() || rest.ends_with(['_', '-', '.']))
        })
}

fn is_known_key(word: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "sk-",
        "ghp_",
        "gho_",
        "ghs_",
        "github_pat_",
        "glpat-",
        "xoxb-",
        "xoxp-",
        "AKIA",
        "eyJ",
        "AIza",
        "hf_",
    ];
    word.split(|ch: char| !ch.is_ascii_alphanumeric() && !"-_.".contains(ch))
        .any(|part| {
            PREFIXES
                .iter()
                .any(|prefix| part.starts_with(prefix) && part.len() > prefix.len() + 8)
        })
}

/// One line of a command or tool input without the secrets people put in
/// them: assignments, flags, headers, logins, known key formats, and URLs.
/// This is a best effort: text like "the password is x" stays.
pub fn line(text: &str) -> String {
    let words = words(text);
    let runs = |name: &str| {
        words
            .iter()
            .any(|word| word.rsplit('/').next() == Some(name))
    };
    let login = runs("sshpass") || runs("login");
    let mysql = runs("mysql") || runs("mysqldump") || runs("mariadb");
    let mut hide_next = false;
    let mut out: Vec<String> = Vec::new();
    for word in &words {
        // `--with-token <<< value`
        if hide_next && word.starts_with('<') && word.trim_start_matches('<').is_empty() {
            out.push(word.to_string());
            continue;
        }
        if std::mem::take(&mut hide_next) {
            out.push("***".to_string());
            continue;
        }
        if is_known_key(word) {
            out.push("***".to_string());
            continue;
        }
        if matches!(*word, "-u" | "--user" | "--proxy-user") && runs("curl")
            || *word == "-p" && login
        {
            hide_next = true;
            out.push(word.to_string());
            continue;
        }
        if mysql && word.starts_with("-p") && word.len() > 2 && !word.starts_with("--") {
            out.push("-p***".to_string());
            continue;
        }
        let mark = |ch: char| "\"'`(){}[],;".contains(ch);
        let bare = word.trim_matches(mark);
        if let Some(at) = bare.find(['=', ':']) {
            let (name, value) = (&bare[..at], bare[at + 1..].trim_matches(mark));
            if is_secret_name(name) && !value.starts_with("//") {
                let lower = name.to_ascii_lowercase();
                if lower.contains("authorization") || lower.contains("cookie") {
                    // Everything after it belongs to the header.
                    out.push(format!("{name}: ***"));
                    return out.join(" ");
                }
                if value.is_empty() {
                    hide_next = true;
                    out.push(word.to_string());
                } else {
                    out.push(format!("{name}{}***", &bare[at..=at]));
                }
                continue;
            }
        } else if word.starts_with('-') && is_secret_name(word)
            || bare.eq_ignore_ascii_case("bearer")
        {
            hide_next = true;
            out.push(word.to_string());
            continue;
        }
        // A quoted argument can hold a header, a JSON body, or a command.
        let quote = word.find(['"', '\'']);
        match quote {
            Some(at) if word[at + 1..].contains(char::is_whitespace) => {
                let (before, inside) = word.split_at(at + 1);
                let mark = &inside[inside.len() - usize::from(inside.ends_with(['"', '\'']))..];
                let inside = &inside[..inside.len() - mark.len()];
                out.push(format!("{before}{}{mark}", line(inside)));
            }
            _ => out.push(url(word)),
        }
    }
    out.join(" ")
}

/// Hides secrets in config values. Headers and environment variables hold
/// them under any name, so those are hidden whole.
pub fn json(value: &mut Value) {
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
                    json(item);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(json),
        Value::String(text) => *text = urls(text),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_commands_stay_as_they_are() {
        for raw in [
            "cargo test --locked",
            "git log a:b",
            "mkdir -p src/deep",
            "grep -rn \"fn main\" src | head -5",
            "docker run -p 8080:80 web",
            "sed -i 's/a b/c/' file",
            "echo it's fine",
            "ls key.pem passwords/",
        ] {
            assert_eq!(line(raw), raw);
        }
        assert_eq!(line("  ls\n\n-la  "), "ls -la");
        assert_eq!(
            urls("a://x.dev\n  b://me:pw@y.dev/z\n"),
            "a://x.dev\n  b://***@y.dev/z\n"
        );
    }

    #[test]
    fn commands_lose_their_secrets() {
        for raw in [
            r#"curl -H "Authorization: Bearer LEAK" x"#,
            r#"curl -H 'Authorization: token LEAK' x"#,
            r#"curl -H "X-Api-Key: LEAK" x"#,
            r#"curl -b "Cookie: a=LEAK; b=LEAK" x"#,
            r#"curl -u me:LEAK https://x.dev"#,
            r#"/usr/bin/curl --user me:LEAK https://x.dev"#,
            r#"export DB_PASSWORD="LEAK" && run"#,
            r#"export DB_PASSWORD="LEAK two LEAK" && run"#,
            r#"PGPASSWORD=LEAK psql"#,
            r#"mysql -u me -pLEAK db"#,
            r#"sshpass -p LEAK ssh h"#,
            r#"curl -d '{"password":"LEAK","a":1}' x"#,
            r#"curl -d '{"password": "LEAK", "a":1}' x"#,
            r#"ssh host "API_TOKEN=LEAK run --token LEAK""#,
            r#"gh auth login --with-token <<< LEAK"#,
            r#"docker login -p LEAK reg"#,
            r#"git clone "https://me:LEAK@x.dev/r?key=LEAK""#,
            r#"URL=postgres://me:LEAK@h/db run"#,
            r#"MY_KEY=LEAK run"#,
            r#"AWS_SECRET_ACCESS_KEY=LEAK aws s3 ls"#,
            r#"--api-key=LEAK"#,
            r#"tok='LEAK'"#,
            "cat <<E > .env\nTOKEN=LEAK\nE",
            r#"echo "unclosed PASSWORD=LEAK"#,
            "echo ghp_0123456789LEAK",
        ] {
            let shown = line(raw);
            assert!(!shown.contains("LEAK"), "{raw} -> {shown}");
            assert!(shown.contains("***"), "{raw} -> {shown}");
        }
    }
}
