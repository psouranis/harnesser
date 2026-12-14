//! Offline plugin adapters: executes a plugin's own injection code in Node
//! with a stubbed OpenCode context, so the preview is instant and no session,
//! probe or harnesser text is involved.

use harnesser_core::Core;
use std::path::{Path, PathBuf};
use std::process::Command;

const RUNNER: &str = r#"
import fs from 'node:fs'
import path from 'node:path'
import { pathToFileURL } from 'node:url'

const dir = process.env.HARNESSER_PLUGIN_DIR
const out = process.env.HARNESSER_ADAPTER_OUT
const seed = '\u0000seed'

function write(system) {
  try { fs.writeFileSync(out, JSON.stringify(system)) } catch (e) {}
}

function entries(d) {
  const found = []
  const plugins = path.join(d, '.opencode/plugins')
  const add = (p) => { if (/\.(mjs|js|ts)$/.test(p)) found.push(p) }
  try { for (const e of fs.readdirSync(plugins)) add(path.join(plugins, e)) } catch (e) {}
  try {
    const pkg = JSON.parse(fs.readFileSync(path.join(d, 'package.json'), 'utf8'))
    const main = pkg.main || pkg.module
    if (main) add(path.join(d, main))
  } catch (e) {}
  add(path.join(d, 'index.js'))
  add(path.join(d, 'index.mjs'))
  try {
    for (const e of fs.readdirSync(d)) add(path.join(d, e))
  } catch (e) {}
  return [...new Set(found)]
}

async function run(entry) {
  const mod = await import(pathToFileURL(entry).href)
  let def = mod.default ?? mod
  const hooks = {}
  const system = [seed]
  const client = { app: { log: () => {} } }
  const ctx = {
    session: { hook: async (name, fn) => { hooks[name] = fn } },
    skill: { transform: async () => {} },
    command: { transform: async () => {} },
  }
  if (typeof def === 'function') {
    const returned = await def({ client, ...ctx })
    if (returned && typeof returned === 'object') Object.assign(hooks, returned)
  } else if (def && typeof def.server === 'function') {
    Object.assign(hooks, (await def.server({ client })) || {})
  } else if (def && typeof def.setup === 'function') {
    await def.setup(ctx)
  }
  if (typeof hooks['experimental.chat.system.transform'] === 'function') {
    await hooks['experimental.chat.system.transform']({}, { system })
  }
  if (typeof hooks['chat.system.transform'] === 'function') {
    await hooks['chat.system.transform']({}, { system })
  }
  if (typeof hooks.context === 'function') {
    await hooks.context({ system })
  }
  write(system)
}

const found = entries(dir)
for (const entry of found) {
  try {
    await run(entry)
    process.exit(0)
  } catch (e) {
    try { fs.appendFileSync(out + '.err', String(e && e.stack || e) + '\n') } catch (_) {}
  }
}
write([seed])
"#;

fn dir_hash(dir: &Path) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(path) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&path) else {
            continue;
        };
        for entry in entries.flatten() {
            let child = entry.path();
            if child.is_dir() {
                if child.file_name().and_then(|name| name.to_str()) != Some("node_modules") {
                    stack.push(child);
                }
            } else if let Ok(bytes) = std::fs::read(&child) {
                child.hash(&mut hasher);
                bytes.hash(&mut hasher);
            }
        }
    }
    format!("{:x}", hasher.finish())
}

fn cache_file(core: &Core, profile: &str, name: &str) -> PathBuf {
    core.roots()
        .state_dir
        .join("adapters")
        .join(format!("{profile}-{name}.json"))
}

/// Whether a plugin's code touches the system prompt at all. Static scan, so
/// the plugins pane can default to the ones that actually inject instructions.
pub fn injects(dir: &Path) -> bool {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(path) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&path) else {
            continue;
        };
        for entry in entries.flatten() {
            let child = entry.path();
            if child.is_dir() {
                if child.file_name().and_then(|name| name.to_str()) != Some("node_modules") {
                    stack.push(child);
                }
                continue;
            }
            if !matches!(
                child.extension().and_then(|value| value.to_str()),
                Some("js" | "mjs" | "ts" | "cjs")
            ) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&child) else {
                continue;
            };
            if text.contains("skill.transform")
                || text.contains("skills.paths")
                || text.contains("system.transform")
                || text.contains("event.system")
                || text.contains("system.push")
                || text.contains("chat.system")
                || text.contains("experimental.chat.system")
            {
                return true;
            }
        }
    }
    false
}

/// Runs the plugin's injection code offline. Returns the injected text when
/// the run produced something beyond the seed.
pub fn offline(core: &Core, profile: &str, name: &str, dir: &Path) -> Option<(String, String)> {
    let signature = dir_hash(dir);
    let cache = cache_file(core, profile, name);
    if let Ok(bytes) = std::fs::read(&cache) {
        if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) {
            if value.get("signature").and_then(|value| value.as_str()) == Some(signature.as_str()) {
                return Some((
                    value
                        .get("text")
                        .and_then(|value| value.as_str())
                        .unwrap_or_default()
                        .trim_start()
                        .to_string(),
                    "computed offline by the plugin's own code".to_string(),
                ));
            }
        }
    }
    let out = std::env::temp_dir().join(format!("harnesser-adapter-{profile}-{name}.json"));
    let _ = std::fs::remove_file(&out);
    let _ = std::fs::remove_file(out.with_extension("json.err"));
    let output = Command::new("node")
        .args(["--input-type=module", "-e", RUNNER])
        .env("HARNESSER_PLUGIN_DIR", dir)
        .env("HARNESSER_ADAPTER_OUT", &out)
        .env("HARNESSER_PROFILE", profile)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let bytes = std::fs::read(&out).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let mut text = String::new();
    if let Some(list) = value.as_array() {
        for part in list {
            let part = part
                .get("text")
                .and_then(|value| value.as_str())
                .or_else(|| part.as_str())
                .unwrap_or_default();
            if !part.trim().is_empty() {
                text.push_str(part.trim_start_matches('\u{0}'));
            }
        }
    }
    let text = text
        .trim_start_matches('\u{0}')
        .trim_start_matches("seed")
        .trim_start()
        .to_string();
    if text.trim().is_empty() {
        return None;
    }
    let payload = serde_json::json!({ "signature": signature, "text": text });
    if let Ok(bytes) = serde_json::to_vec_pretty(&payload) {
        if let Some(parent) = cache.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&cache, bytes);
    }
    Some((
        text,
        "computed offline by the plugin's own code".to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_a_plugins_injection_code_offline() {
        if std::process::Command::new("node")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let temp = std::env::temp_dir().join(format!("harnesser-adapter-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp);
        let plugins = temp.join("plugin/.opencode/plugins");
        std::fs::create_dir_all(&plugins).unwrap();
        std::fs::write(
            plugins.join("sample.mjs"),
            r#"export default {
  async server() {
    return {
      'experimental.chat.system.transform': async (_input, output) => {
        output.system[output.system.length - 1] += '\n\nINJECTED BY THE PLUGIN'
      },
    }
  },
}
"#,
        )
        .unwrap();
        let roots = harnesser_core::Roots::for_home(temp.join("home"));
        let core = harnesser_core::Core::new(roots, Box::new(crate::OpenCodeHarness));
        let preview = offline(&core, "default", "sample", &temp.join("plugin")).unwrap();
        assert!(preview.0.contains("INJECTED BY THE PLUGIN"));
        let _ = std::fs::remove_dir_all(&temp);
    }
}
