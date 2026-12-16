#[derive(Clone, Debug, Default)]
pub struct Frontmatter {
    pub name: Option<String>,
    pub description: Option<String>,
    pub mode: Option<String>,
    pub model: Option<String>,
}

pub fn parse(text: &str) -> Frontmatter {
    let lines: Vec<&str> = text.lines().collect();
    if lines.first().map(|line| line.trim()) != Some("---") {
        return Frontmatter::default();
    }
    let mut metadata = Frontmatter::default();
    let mut index = 1;
    while index < lines.len() {
        let line = lines[index];
        if line.trim() == "---" {
            break;
        }
        index += 1;
        if line.starts_with(' ') || line.starts_with('\t') || line.trim().is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        if value == ">" || value == "|" || value == ">-" || value == "|-" {
            let folded = value.starts_with('>');
            let mut block = Vec::new();
            while index < lines.len() {
                let next = lines[index];
                if !(next.starts_with(' ') || next.starts_with('\t')) {
                    break;
                }
                block.push(next.trim());
                index += 1;
            }
            let joined = if folded {
                block.join(" ")
            } else {
                block.join("\n")
            };
            set_value(&mut metadata, key, joined);
            continue;
        }
        set_value(&mut metadata, key, unquote(value));
    }
    metadata
}

fn set_value(metadata: &mut Frontmatter, key: &str, value: String) {
    match key {
        "name" => metadata.name = Some(value),
        "description" => metadata.description = Some(value),
        "mode" => metadata.mode = Some(value),
        "model" => metadata.model = Some(value),
        _ => {}
    }
}

fn unquote(value: &str) -> String {
    let value = value.trim();
    if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
        // JSON strings cover the double-quoted YAML escapes skills use.
        serde_json::from_str(value).unwrap_or_else(|_| value[1..value.len() - 1].to_string())
    } else if value.len() >= 2 && value.starts_with('\'') && value.ends_with('\'') {
        value[1..value.len() - 1].replace("''", "'")
    } else {
        value.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_simple_frontmatter() {
        let fm = parse("---\nname: Test\ndescription: A thing\nmode: subagent\n---\nbody");
        assert_eq!(fm.name.as_deref(), Some("Test"));
        assert_eq!(fm.description.as_deref(), Some("A thing"));
        assert_eq!(fm.mode.as_deref(), Some("subagent"));
    }

    #[test]
    fn reads_folded_description() {
        let fm = parse("---\ndescription: >\n  one\n  two\n---\nbody");
        assert_eq!(fm.description.as_deref(), Some("one two"));
    }

    #[test]
    fn unescapes_quoted_scalars() {
        let fm = parse("---\nname: 'it''s'\ndescription: \"say \\\"hi\\\" now\"\n---\n");
        assert_eq!(fm.name.as_deref(), Some("it's"));
        assert_eq!(fm.description.as_deref(), Some("say \"hi\" now"));
    }

    #[test]
    fn ignores_body() {
        let fm = parse("no frontmatter\n---\nname: nope\n---\n");
        assert!(fm.name.is_none());
    }
}
