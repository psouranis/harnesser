pub use harnesser_opencode::prompt::{fetch, resolve};
use serde_json::Value;

pub fn print(data: &Value, raw: bool, base: bool) {
    let Some(parts) = data.get("parts").and_then(Value::as_array) else {
        return;
    };
    if base {
        if let Some(text) = harnesser_opencode::prompt::base(data) {
            println!("{text}");
        }
        return;
    }
    if raw {
        for part in parts {
            if let Some(text) = part.get("text").and_then(Value::as_str) {
                println!("{text}");
            }
        }
        return;
    }
    for (index, part) in parts.iter().enumerate() {
        let Some(text) = part.get("text").and_then(Value::as_str) else {
            continue;
        };
        if text.is_empty() {
            continue;
        }
        let title = part.get("title").and_then(Value::as_str).unwrap_or("part");
        let tokens = part.get("tokens").and_then(Value::as_u64).unwrap_or(0);
        println!("===== part {index} · {title} · {tokens} tokens =====");
        println!("{text}");
        println!();
    }
}
