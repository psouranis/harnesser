use harnesser_core::ports::{BoxNeeds, LaunchRequest, LaunchSpec, Plan};
use harnesser_core::{jsonc, Result};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub fn build(plan: &Plan, request: &LaunchRequest) -> Result<LaunchSpec> {
    let program =
        std::env::var("HARNESSER_OPENCODE_BIN").unwrap_or_else(|_| "opencode".to_string());
    let mut args = vec!["--standalone".to_string()];
    if let Some(directory) = &request.directory {
        args.push(directory.display().to_string());
    }
    args.extend(request.args.iter().cloned());

    let mut env = BTreeMap::new();
    env.insert(
        "OPENCODE_CONFIG_DIR".to_string(),
        plan.dest.display().to_string(),
    );
    env.insert(
        "OPENCODE_CONFIG".to_string(),
        plan.dest.join("overrides.json").display().to_string(),
    );
    env.insert("HARNESSER_PROFILE".to_string(), plan.profile_id.clone());

    Ok(LaunchSpec {
        program,
        args,
        env,
        cwd: request.directory.clone(),
        unset_env: vec![
            "OPENCODE_CONFIG_CONTENT".to_string(),
            "OPENCODE_CLI_CONFIG_CONTENT".to_string(),
        ],
        config_dir: Some(plan.dest.clone()),
    })
}

/// OpenCode's logins, the files its config names with `{file:...}`, and the
/// localhost ports its config points at.
pub fn box_needs(config_dir: &Path, home: &Path) -> Result<BoxNeeds> {
    // A box has no XDG_DATA_HOME, so OpenCode uses the default folder there.
    let logins = (
        crate::usage::database(home).with_file_name("auth.json"),
        home.join(".local/share/opencode/auth.json"),
    );
    let mut needs = BoxNeeds {
        read_paths: vec![logins],
        local_ports: vec![],
    };
    for name in ["opencode.json", "opencode.jsonc", "overrides.json"] {
        let path = config_dir.join(name);
        if path.is_file() {
            add_needs(&jsonc::read_jsonc(&path)?, home, &mut needs);
        }
    }
    needs.read_paths.sort();
    needs.read_paths.dedup();
    needs.local_ports.sort_unstable();
    needs.local_ports.dedup();
    Ok(needs)
}

fn add_needs(value: &Value, home: &Path, needs: &mut BoxNeeds) {
    match value {
        Value::String(text) => {
            let files = named_files(text, home);
            needs
                .read_paths
                .extend(files.into_iter().map(|path| (path.clone(), path)));
            needs.local_ports.extend(local_ports(text));
        }
        Value::Array(items) => items.iter().for_each(|item| add_needs(item, home, needs)),
        Value::Object(map) => map.values().for_each(|item| add_needs(item, home, needs)),
        _ => {}
    }
}

/// Absolute and `~/` paths in `{file:...}`. Relative ones live beside the
/// config, which the box has anyway.
fn named_files(text: &str, home: &Path) -> Vec<PathBuf> {
    text.split("{file:")
        .skip(1)
        .filter_map(|rest| rest.split_once('}'))
        .filter_map(|(path, _)| match path.trim().strip_prefix("~/") {
            Some(rest) => Some(home.join(rest)),
            None => Some(PathBuf::from(path.trim())).filter(|path| path.is_absolute()),
        })
        .collect()
}

fn local_ports(text: &str) -> Vec<u16> {
    ["://127.0.0.1:", "://localhost:", "://[::1]:"]
        .iter()
        .flat_map(|host| text.split(host).skip(1))
        .filter_map(|rest| {
            let end = rest
                .find(|ch: char| !ch.is_ascii_digit())
                .unwrap_or(rest.len());
            rest[..end].parse().ok()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_box_gets_the_key_files_and_local_servers_the_config_names() {
        let dir = std::env::temp_dir().join(format!("harn-box-needs-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("opencode.jsonc"),
            r#"{// not http://localhost:9999
                "provider":{"local":{"options":{"apiKey":"{file:~/.keys/local}",
                "baseURL":"http://127.0.0.1:8080/v1"}},
                "far":{"options":{"apiKey":"{file:/etc/keys/far}",
                "baseURL":"https://api.example.com:9000/v1"}}},
                "instructions":"{file:./rules.md}"}"#,
        )
        .unwrap();
        fs::write(
            dir.join("overrides.json"),
            r#"{"a":"http://localhost:11434","b":"http://127.0.0.1:8080","c":"http://localhost"}"#,
        )
        .unwrap();
        let needs = box_needs(&dir, Path::new("/home/me"));
        fs::remove_dir_all(&dir).unwrap();
        let needs = needs.unwrap();
        assert_eq!(needs.local_ports, vec![8080, 11434]);
        for path in ["/etc/keys/far", "/home/me/.keys/local"] {
            let path = PathBuf::from(path);
            assert!(needs.read_paths.contains(&(path.clone(), path)));
        }
        assert_eq!(needs.read_paths.len(), 3, "{:?}", needs.read_paths);
        let logins = Path::new("/home/me/.local/share/opencode/auth.json");
        assert!(needs.read_paths.iter().any(|(_, inside)| inside == logins));
    }
}
