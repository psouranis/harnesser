//! OpenCode in a box: which model providers a profile uses, with their keys,
//! and a config that calls them through harn's broker instead.

use crate::{login, usage};
use harnesser_core::gate::{Auth, Key, Login, ModelAccess, ModelApi};
use harnesser_core::ports::BoxNeeds;
use harnesser_core::util::atomic_write;
use harnesser_core::{jsonc, Error, Result};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The config files of a generated profile; later ones win.
const CONFIGS: [&str; 3] = ["opencode.json", "opencode.jsonc", "overrides.json"];

/// OpenCode's list of current models. Without it, OpenCode uses the list it
/// was released with.
const MODEL_LIST: &str = "models.opencode.ai";

/// Providers whose address and login OpenCode knows itself: the provider, its
/// base URL, and the saved logins it accepts.
const BUILT_IN: [(&str, &str, &[&str]); 2] = [
    ("opencode", "https://opencode.ai/inference", &["opencode"]),
    (
        "opencode-go",
        "https://opencode.ai/inference/go",
        &["opencode-go", "opencode"],
    ),
];

/// Settings that hold a key.
const KEYS: [&str; 3] = ["apiKey", "authToken", "accessToken"];

/// What the config files say about one provider.
#[derive(Default)]
struct Found {
    url: Option<String>,
    key: Option<Key>,
    headers: BTreeMap<String, Key>,
}

/// The model providers this profile can use in a box, with their real logins.
pub fn models(config_dir: &Path, home: &Path) -> Result<Vec<ModelApi>> {
    let mut found: BTreeMap<String, Found> = BTreeMap::new();
    for (id, _, _) in BUILT_IN {
        found.entry(id.to_string()).or_default();
    }
    for (_, mut config) in configs(config_dir)? {
        for (id, provider) in providers(&mut config) {
            let read = |value: &Value| expand(value.as_str()?, config_dir, home);
            let found = found.entry(id.clone()).or_default();
            let mut headers = vec![provider.remove("headers")];
            for settings in settings(provider) {
                found.url = settings.get("baseURL").and_then(read).or(found.url.take());
                let key = KEYS.iter().find_map(|name| read(settings.get(*name)?));
                found.key = key.and_then(|key| Key::new(&key)).or(found.key.take());
                headers.push(settings.remove("headers"));
            }
            for (name, value) in headers
                .iter()
                .flatten()
                .filter_map(Value::as_object)
                .flatten()
            {
                if let Some(value) = read(value).and_then(|value| Key::new(&value)) {
                    found.headers.insert(name.to_ascii_lowercase(), value);
                }
            }
        }
    }
    let database = usage::database(home);
    let last_try = login::LastTry::default();
    let mut apis = Vec::new();
    for (id, Found { url, key, headers }) in found {
        let built_in = BUILT_IN.iter().find(|(known, _, _)| *known == id);
        let login = match (key, built_in) {
            (Some(key), _) => Some(fixed(Some(key))),
            (None, Some((_, _, logins))) => {
                login::saved(&database, logins, &last_try).or_else(|| {
                    Some(fixed(Some(Key::new(
                        &std::env::var("OPENCODE_API_KEY").ok()?,
                    )?)))
                })
            }
            (None, None) => None,
        };
        let login = with_headers(login, headers);
        let routes = match (url, built_in) {
            (Some(url), _) if is_base_url(&url) => vec![("/".to_string(), url)],
            // OpenCode sends every call to the one address it is given, but
            // these providers have one for each kind of request.
            (None, Some((_, root, _))) if login.is_some() => vec![
                ("/messages".into(), format!("{root}/anthropic/v1")),
                ("/models/".into(), format!("{root}/google/v1beta")),
                ("/interactions".into(), format!("{root}/google/v1beta")),
                ("/".into(), format!("{root}/openai/v1")),
            ],
            _ => continue,
        };
        apis.push(ModelApi { id, routes, login });
    }
    Ok(apis)
}

/// Points the config in `config_dir` at `models`, takes the keys out of it,
/// and lists what else OpenCode needs from outside the box: the files its
/// config names with `{file:...}`, and the localhost ports in its URLs.
pub fn needs(config_dir: &Path, home: &Path, models: &ModelAccess) -> Result<BoxNeeds> {
    let mut needs = BoxNeeds {
        sites: vec![MODEL_LIST.to_string()],
        ..BoxNeeds::default()
    };
    let mut configs = configs(config_dir)?;
    // Providers the config does not mention still need the broker's address.
    let overrides = config_dir.join("overrides.json");
    if !configs.iter().any(|(path, _)| *path == overrides) {
        configs.push((overrides.clone(), json!({})));
    }
    for (path, mut config) in configs {
        if path == overrides {
            add_built_in(&mut config, models)?;
        }
        for (id, provider) in providers(&mut config) {
            let Some(url) = models.url(id) else {
                needs.notes.push(format!(
                    "{id} has no address in the config, so its models do not work in a box"
                ));
                provider.clear();
                continue;
            };
            // The broker sends these.
            provider.remove("headers");
            for settings in settings(provider) {
                settings.remove("headers");
            }
            if take_keys_out(provider) {
                needs.notes.push(format!(
                    "a box does not get the files and per-model headers in {id}'s settings"
                ));
            }
            for settings in settings(provider) {
                settings.insert("baseURL".into(), json!(url));
                settings.insert("apiKey".into(), json!(models.token()));
            }
        }
        add_needs(&config, home, &mut needs);
        let text = serde_json::to_vec_pretty(&config)
            .map_err(|err| Error::json(format!("write {}", path.display()), err))?;
        atomic_write(&path, &text, 0o600)?;
    }
    if BUILT_IN.iter().all(|(id, _, _)| models.url(id).is_none()) {
        needs
            .notes
            .push("no OpenCode login found, so OpenCode's own models do not work in a box".into());
    }
    needs.read_paths.sort();
    needs.read_paths.dedup();
    for (path, _) in &needs.read_paths {
        needs.notes.push(format!(
            "the agent can read {}, which the config names",
            path.display()
        ));
    }
    needs.local_ports.sort_unstable();
    needs.local_ports.dedup();
    needs.notes.sort();
    needs.notes.dedup();
    Ok(needs)
}

fn configs(config_dir: &Path) -> Result<Vec<(PathBuf, Value)>> {
    CONFIGS
        .iter()
        .map(|name| config_dir.join(name))
        .filter(|path| path.is_file())
        .map(|path| Ok((path.clone(), jsonc::read_jsonc(&path)?)))
        .collect()
}

/// `providers`, or `provider` in OpenCode's older format.
fn providers(config: &mut Value) -> impl Iterator<Item = (&String, &mut Map<String, Value>)> {
    config
        .as_object_mut()
        .into_iter()
        .flatten()
        .filter(|(name, _)| matches!(name.as_str(), "provider" | "providers"))
        .filter_map(|(_, providers)| providers.as_object_mut())
        .flatten()
        .filter_map(|(id, provider)| Some((id, provider.as_object_mut()?)))
}

/// `settings`, or `options` in the older format; added when there is neither.
fn settings(provider: &mut Map<String, Value>) -> impl Iterator<Item = &mut Map<String, Value>> {
    if !provider.contains_key("settings") && !provider.contains_key("options") {
        provider.insert("settings".into(), json!({}));
    }
    provider
        .iter_mut()
        .filter(|(name, _)| matches!(name.as_str(), "settings" | "options"))
        .filter_map(|(_, settings)| settings.as_object_mut())
}

fn add_built_in(config: &mut Value, models: &ModelAccess) -> Result<()> {
    let config = config
        .as_object_mut()
        .ok_or_else(|| Error::InvalidInput("overrides.json is not an object".into()))?;
    let name = if config.contains_key("provider") {
        "provider"
    } else {
        "providers"
    };
    let providers = config.entry(name).or_insert_with(|| json!({}));
    for (id, _, _) in BUILT_IN {
        if let (Some(_), Some(providers)) = (models.url(id), providers.as_object_mut()) {
            providers.entry(id).or_insert_with(|| json!({}));
        }
    }
    Ok(())
}

/// `text` with each `{file:...}` and `{env:...}` replaced by what it names,
/// or `None` if one of them is missing.
fn expand(text: &str, config_dir: &Path, home: &Path) -> Option<String> {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest
        .find("{file:")
        .into_iter()
        .chain(rest.find("{env:"))
        .min()
    {
        let (name, after) = rest[at + 1..].split_once('}')?;
        out.push_str(&rest[..at]);
        match name.split_once(':')? {
            ("env", name) => out.push_str(&std::env::var(name.trim()).ok()?),
            (_, path) => {
                let path = match path.trim().strip_prefix("~/") {
                    Some(rest) => home.join(rest),
                    None => config_dir.join(path.trim()),
                };
                out.push_str(std::fs::read_to_string(path).ok()?.trim());
            }
        }
        rest = after;
    }
    out.push_str(rest);
    Some(out)
}

fn is_base_url(url: &str) -> bool {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"));
    rest.is_some_and(|rest| {
        !rest.is_empty()
            && rest.bytes().all(|byte| {
                byte.is_ascii_graphic() && !matches!(byte, b'?' | b'#' | b'@' | b'{' | b'\\')
            })
    })
}

/// A key that does not change while the box runs.
fn fixed(key: Option<Key>) -> Login {
    let auth = Auth {
        key,
        headers: vec![],
    };
    Arc::new(move || Some(auth.clone()))
}

/// `login`, plus the headers the config sets. They often hold a key too.
fn with_headers(login: Option<Login>, headers: BTreeMap<String, Key>) -> Option<Login> {
    if headers.is_empty() {
        return login;
    }
    let login = login.unwrap_or_else(|| fixed(None));
    Some(Arc::new(move || {
        let mut auth = login()?;
        auth.headers.retain(|(name, _)| !headers.contains_key(name));
        auth.headers.extend(headers.clone());
        Some(auth)
    }))
}

/// Takes keys, headers, and settings that name a file out of a provider's
/// config. Returns whether that lost anything the broker does not make up for.
fn take_keys_out(map: &mut Map<String, Value>) -> bool {
    let mut lost = false;
    map.retain(|name, value| {
        if KEYS.contains(&name.as_str()) {
            return false;
        }
        let keep = name != "headers" && keep_without_keys(value, &mut lost);
        lost |= !keep;
        keep
    });
    lost
}

fn keep_without_keys(value: &mut Value, lost: &mut bool) -> bool {
    match value {
        Value::String(text) => return !text.contains("{file:"),
        Value::Object(map) => *lost |= take_keys_out(map),
        Value::Array(items) => items.retain_mut(|item| {
            let keep = keep_without_keys(item, lost);
            *lost |= !keep;
            keep
        }),
        _ => {}
    }
    true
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

    /// A home with a config folder and one saved OpenCode login.
    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let home = std::env::temp_dir().join(format!("harn-boxed-{}", std::process::id()));
            let _ = fs::remove_dir_all(&home);
            let login = r#"{"type":"key","key":"go-secret"}"#;
            login::tests::database(&home, &[("opencode-go", login, Some(1), 1)]);
            fs::create_dir_all(home.join("config")).unwrap();
            fs::create_dir_all(home.join(".keys")).unwrap();
            Self(home)
        }

        fn config(&self) -> PathBuf {
            self.0.join("config")
        }

        fn write(&self, name: &str, text: &str) {
            fs::write(self.0.join(name), text).unwrap();
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_box_config_has_the_brokers_address_and_no_keys() {
        let fixture = Fixture::new();
        fixture.write(".keys/local", "local-secret\n");
        fixture.write(
            "config/opencode.jsonc",
            r#"{// not http://localhost:9999
                "model": "local/qwen",
                "provider": {
                    "local": {"npm": "x", "options": {"apiKey": "{file:~/.keys/local}",
                        "baseURL": "http://127.0.0.1:8080/v1", "timeout": 5}},
                    "literal": {"options": {"apiKey": "literal-secret",
                        "baseURL": "https://api.example.com:9000/v1"}},
                    "keyless": {"options": {"baseURL": "http://10.0.0.5:1234/v1"}},
                    "header": {"options": {"baseURL": "https://gw.example.com/v1",
                            "headers": {"X-Api-Key": "option-secret"},
                            "tls": {"key": "{file:/etc/keys/tls}", "cert": "public"}},
                        "apiKey": "{file:~/.keys/stray}", "note": "{file:~/.keys/stray}",
                        "list": ["{file:~/.keys/stray}", {"authToken": "list-secret"}, 1],
                        "headers": {"Authorization": "Bearer {file:~/.keys/local}", "X-Team": "a b"},
                        "models": {"m": {"options": {"apiKey": "model-secret"},
                            "headers": {"x-key": "literal-secret"}, "limit": 7}}},
                    "lost": {"options": {"apiKey": "lost-secret", "secretKey": "other-secret"}}},
                "mcp": {"docs": {"url": "http://localhost:11434/mcp",
                    "headers": {"x-key": "{file:/etc/keys/docs}"}}},
                "instructions": "{file:./rules.md}"}"#,
        );
        let models = models(&fixture.config(), &fixture.0).unwrap();
        let of = |id: &str| models.iter().find(|api| api.id == id);
        let auth = |id: &str| of(id)?.login.as_ref()?();
        let key = |id: &str| auth(id)?.key;
        assert_eq!(key("local"), Key::new("local-secret"));
        assert_eq!(
            of("local").unwrap().routes,
            [("/".to_string(), "http://127.0.0.1:8080/v1".to_string())]
        );
        assert_eq!(key("literal"), Key::new("literal-secret"));
        assert!(of("keyless").unwrap().login.is_none());
        assert_eq!(key("opencode-go"), Key::new("go-secret"));
        let go = &of("opencode-go").unwrap().routes;
        for (path, base) in [
            ("/chat/completions", "openai/v1"),
            ("/models", "openai/v1"),
            ("/messages", "anthropic/v1"),
            ("/models/gemini:streamGenerateContent", "google/v1beta"),
            ("/interactions", "google/v1beta"),
        ] {
            let (_, found) = go
                .iter()
                .find(|(start, _)| path.starts_with(start))
                .unwrap();
            assert_eq!(*found, format!("https://opencode.ai/inference/go/{base}"));
        }
        assert!(of("opencode").is_none() || std::env::var_os("OPENCODE_API_KEY").is_some());
        assert!(of("lost").is_none());
        let header = auth("header").unwrap();
        assert!(header.key.is_none());
        let value = |text: &str| Key::new(text).unwrap();
        assert_eq!(
            header.headers,
            [
                ("authorization".into(), value("Bearer local-secret")),
                ("x-api-key".into(), value("option-secret")),
                ("x-team".into(), value("a b")),
            ]
        );

        let access = ModelAccess::start(models).unwrap();
        let needs = needs(&fixture.config(), &fixture.0, &access).unwrap();
        let mut text = String::new();
        for name in ["opencode.jsonc", "overrides.json"] {
            text += &fs::read_to_string(fixture.config().join(name)).unwrap();
        }
        assert!(
            !text.contains("secret") && !text.contains(".keys"),
            "{text}"
        );
        let config = jsonc::read_jsonc(&fixture.config().join("opencode.jsonc")).unwrap();
        let local = &config["provider"]["local"]["options"];
        assert_eq!(local["baseURL"], json!(access.url("local")));
        assert_eq!(local["apiKey"], json!(access.token()));
        assert_eq!(local["timeout"], json!(5));
        assert_eq!(config["provider"]["lost"], json!({}));
        let header = &config["provider"]["header"];
        let (url, token) = (access.url("header"), access.token());
        assert_eq!(
            *header,
            json!({
                "options": {"baseURL": url, "apiKey": token, "tls": {"cert": "public"}},
                "list": [{}, 1],
                "models": {"m": {"options": {}, "limit": 7}},
            })
        );
        let added = jsonc::read_jsonc(&fixture.config().join("overrides.json")).unwrap();
        assert_eq!(
            added["providers"]["opencode-go"]["settings"]["baseURL"],
            json!(access.url("opencode-go"))
        );

        // The broker's port is in the config now, and the model server's is not.
        let broker = local_ports(&access.url("local").unwrap())[0];
        let mut ports = vec![11434, broker];
        ports.sort_unstable();
        assert_eq!(needs.local_ports, ports);
        let docs = PathBuf::from("/etc/keys/docs");
        assert_eq!(needs.read_paths, [(docs.clone(), docs)]);
        assert_eq!(needs.sites, [MODEL_LIST]);
        assert_eq!(needs.notes.len(), 3, "{:?}", needs.notes);
        assert!(needs.notes[0].contains("header's settings"));
        assert!(needs.notes[1].starts_with("lost has no address"));
        assert!(needs.notes[2].contains("/etc/keys/docs"));
    }

    #[test]
    fn addresses_that_could_mislead_the_broker_are_not_used() {
        for url in [
            "",
            "https://",
            "ftp://a.example",
            "https://a.example/${REGION}",
            "https://user@a.example",
            "https://a.example/v1?x=1",
            "https://a.example\\@b.example",
        ] {
            assert!(!is_base_url(url), "{url}");
        }
        assert!(is_base_url("http://127.0.0.1:8080/v1"));
    }
}
