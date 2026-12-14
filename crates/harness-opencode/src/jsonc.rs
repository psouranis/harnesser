use harnesser_core::error::{Error, Result};
use std::fs;
use std::path::Path;

/// Strip JSONC comments and trailing commas, preserving strings.
///
/// OpenCode reads `.jsonc`; serde_json does not. This is a lexical filter,
/// not a parser: serde_json still validates the result.
pub(crate) fn strip(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut index = 0;
    let mut in_string = false;
    let mut escaped = false;
    let mut line_comment = false;
    let mut block_comment = false;

    while index < chars.len() {
        let current = chars[index];
        let next = chars.get(index + 1).copied();

        if line_comment {
            if current == '\n' {
                line_comment = false;
                out.push('\n');
            }
            index += 1;
            continue;
        }
        if block_comment {
            if current == '*' && next == Some('/') {
                block_comment = false;
                index += 2;
            } else {
                if current == '\n' {
                    out.push('\n');
                }
                index += 1;
            }
            continue;
        }
        if in_string {
            out.push(current);
            if escaped {
                escaped = false;
            } else if current == '\\' {
                escaped = true;
            } else if current == '"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        if current == '"' {
            in_string = true;
            out.push(current);
            index += 1;
            continue;
        }
        if current == '/' && next == Some('/') {
            line_comment = true;
            index += 2;
            continue;
        }
        if current == '/' && next == Some('*') {
            block_comment = true;
            index += 2;
            continue;
        }
        out.push(current);
        index += 1;
    }

    strip_trailing_commas(&out)
}

fn strip_trailing_commas(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut in_string = false;
    let mut escaped = false;
    let mut index = 0;
    while index < chars.len() {
        let current = chars[index];
        if in_string {
            out.push(current);
            if escaped {
                escaped = false;
            } else if current == '\\' {
                escaped = true;
            } else if current == '"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        if current == '"' {
            in_string = true;
            out.push(current);
            index += 1;
            continue;
        }
        if current == ',' {
            let mut look = index + 1;
            while look < chars.len() && chars[look].is_whitespace() {
                look += 1;
            }
            if look < chars.len() && (chars[look] == '}' || chars[look] == ']') {
                index += 1;
                continue;
            }
        }
        out.push(current);
        index += 1;
    }
    out
}

pub fn read_jsonc(path: &Path) -> Result<serde_json::Value> {
    let text = fs::read_to_string(path)
        .map_err(|err| Error::io(format!("read {}", path.display()), err))?;
    let clean = strip(&text);
    serde_json::from_str(&clean)
        .map_err(|err| Error::json(format!("parse {}", path.display()), err))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_comments_and_trailing_commas() {
        let input = r#"{
            // line
            "url": "https://example.com/a//b",
            "text": "a /* not a comment */ b",
            /* block */
            "list": [1, 2,],
        }"#;
        let value: serde_json::Value = serde_json::from_str(&strip(input)).unwrap();
        assert_eq!(value["url"], "https://example.com/a//b");
        assert_eq!(value["text"], "a /* not a comment */ b");
        assert_eq!(value["list"][1], 2);
    }

    #[test]
    fn keeps_escaped_quotes() {
        let input = r#"{"a":"say \"hi\" // ok",}"#;
        let value: serde_json::Value = serde_json::from_str(&strip(input)).unwrap();
        assert_eq!(value["a"], "say \"hi\" // ok");
    }
}
