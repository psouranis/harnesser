//! Which profile each session ran under. A small plugin in every generated
//! profile writes it down, because OpenCode itself does not.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Sorts after other plugins, like harn's preview probe.
pub const PLUGIN_FILE: &str = "zz-harn-session.ts";

/// harn's own runs (measuring, checks, previews, evals) set this, so they do
/// not count as work done in the profile.
pub const NO_TAG: &str = "HARNESSER_NO_TAG";

pub fn file(state_dir: &Path, profile: &str) -> PathBuf {
    state_dir.join("sessions").join(format!("{profile}.jsonl"))
}

/// The plugin text. It only appends one line per session and never throws,
/// so it cannot break or slow a session.
pub fn plugin(profile: &str, file: &Path) -> String {
    let profile = serde_json::to_string(profile).unwrap_or_default();
    let file = serde_json::to_string(&file.display().to_string()).unwrap_or_default();
    format!(
        r#"// Written by harn: records which profile each session runs under.
import fs from 'node:fs'
import path from 'node:path'

const PROFILE = {profile}
const FILE = {file}
const seen = new Set()

// Writes in the background, so a slow disk never holds up a session. A
// failed write is tried again on the session's next step.
async function write(id) {{
  const line = JSON.stringify({{ session: id, profile: PROFILE, at: Math.floor(Date.now() / 1000) }})
  await fs.promises.mkdir(path.dirname(FILE), {{ recursive: true }})
  await fs.promises.appendFile(FILE, line + '\n')
}}

export default {{
  id: 'harnesser-session-tag',
  async setup(ctx) {{
    try {{
      if (process.env.{NO_TAG}) return
      await ctx.session.hook('context', (event) => {{
        try {{
          const id = event?.sessionID
          if (!id || seen.has(id)) return
          seen.add(id)
          write(id).catch(() => seen.delete(id))
        }} catch {{}}
      }})
    }} catch {{}}
  }},
}}
"#
    )
}

/// Every session's tags, oldest first: `(unix seconds, profile)`.
#[derive(Clone, Debug, Default)]
pub struct Tags(pub HashMap<String, Vec<(u64, String)>>);

#[derive(serde::Deserialize)]
struct Line {
    session: String,
    at: u64,
}

impl Tags {
    /// The profile running `session` at `at`, if it was tagged by then.
    pub fn at(&self, session: &str, at: u64) -> Option<&str> {
        let tags = self.0.get(session)?;
        tags.iter()
            .rev()
            .find(|(when, _)| *when <= at)
            .map(|(_, profile)| profile.as_str())
    }

    /// When the profile's first session was tagged.
    pub fn first(&self, profile: &str) -> Option<u64> {
        self.0
            .values()
            .flatten()
            .filter(|(_, id)| id == profile)
            .map(|(at, _)| *at)
            .min()
    }

    pub fn is_tagged(&self, session: &str) -> bool {
        self.0.contains_key(session)
    }
}

/// Reads every profile's tag file. Lines it cannot read are skipped.
pub fn load(state_dir: &Path) -> Tags {
    let mut tags: HashMap<String, Vec<(u64, String)>> = HashMap::new();
    let Ok(entries) = fs::read_dir(state_dir.join("sessions")) else {
        return Tags::default();
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
            continue;
        }
        let Some(profile) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        // Bytes, so one torn line cannot hide the rest of the file.
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        for line in bytes.split(|byte| *byte == b'\n') {
            if let Ok(line) = serde_json::from_slice::<Line>(line) {
                tags.entry(line.session)
                    .or_default()
                    .push((line.at, profile.to_string()));
            }
        }
    }
    for list in tags.values_mut() {
        list.sort();
    }
    Tags(tags)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("harn-tags-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn plugin_names_its_profile_and_file() {
        let text = plugin("le\"an", Path::new("/state/sessions/le\"an.jsonl"));
        assert!(text.contains(r#"const PROFILE = "le\"an""#), "{text}");
        assert!(text.contains(r#"/state/sessions/le\"an.jsonl""#), "{text}");
        for needle in [NO_TAG, "sessionID", "appendFile", "catch {}"] {
            assert!(text.contains(needle), "{needle}");
        }
    }

    #[test]
    fn plugin_appends_once_and_respects_no_tag() {
        if Command::new("node").arg("--version").output().is_err() {
            return;
        }
        let dir = temp("node");
        let file = dir.join("out/lean.jsonl");
        fs::write(dir.join("plugin.mjs"), plugin("lean", &file)).unwrap();
        let driver = r#"
            const { default: plugin } = await import(process.argv[1])
            let hook
            await plugin.setup({ session: { hook: async (_, f) => { hook = f } } })
            if (hook) { hook({ sessionID: 's1' }); hook({ sessionID: 's1' }); hook({ sessionID: 's2' }); hook({}) }
        "#;
        let run = |skip: bool| {
            let mut command = Command::new("node");
            command
                .args(["--input-type=module", "-e", driver])
                .arg(dir.join("plugin.mjs"))
                .env_remove(NO_TAG);
            if skip {
                command.env(NO_TAG, "1");
            }
            assert!(command.status().unwrap().success());
        };
        run(true);
        assert!(!file.exists());
        run(false);
        let text = fs::read_to_string(&file).unwrap();
        let lines: Vec<serde_json::Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines.len(), 2, "{text}");
        assert_eq!(lines[0]["session"], "s1");
        assert_eq!(lines[1]["profile"], "lean");
        assert!(lines[1]["at"].as_u64().unwrap() > 1_700_000_000);
        let _ = fs::remove_dir_all(&dir);
    }

    fn node(dir: &Path, driver: &str) -> bool {
        Command::new("node")
            .args(["--input-type=module", "-e", driver])
            .arg(dir.join("plugin.mjs"))
            .env_remove(NO_TAG)
            .status()
            .unwrap()
            .success()
    }

    #[test]
    fn setup_never_throws_without_a_session_api() {
        if Command::new("node").arg("--version").output().is_err() {
            return;
        }
        let dir = temp("nosession");
        fs::write(dir.join("plugin.mjs"), plugin("lean", &dir.join("x.jsonl"))).unwrap();
        let driver = r#"
            const { default: plugin } = await import(process.argv[1])
            await plugin.setup({})
            await plugin.setup({ session: { hook: async () => { throw new Error('no') } } })
        "#;
        assert!(node(&dir, driver));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_append_is_retried_on_the_next_step() {
        if Command::new("node").arg("--version").output().is_err() {
            return;
        }
        let dir = temp("retry");
        let blocker = dir.join("out");
        let file = blocker.join("lean.jsonl");
        fs::write(dir.join("plugin.mjs"), plugin("lean", &file)).unwrap();
        // `out` starts as a file, so the first append cannot create its folder.
        fs::write(&blocker, "").unwrap();
        let driver = format!(
            r#"
            import fs from 'node:fs'
            const {{ default: plugin }} = await import(process.argv[1])
            let hook
            await plugin.setup({{ session: {{ hook: async (_, f) => {{ hook = f }} }} }})
            const wait = () => new Promise((done) => setTimeout(done, 100))
            const back = hook({{ sessionID: 's1' }})
            if (back && typeof back.then === 'function') throw new Error('the hook waited')
            await wait()
            fs.rmSync({blocker})
            hook({{ sessionID: 's1' }})
            await wait()
            hook({{ sessionID: 's1' }})
            await wait()
        "#,
            blocker = serde_json::to_string(&blocker.display().to_string()).unwrap()
        );
        assert!(node(&dir, &driver));
        let text = fs::read_to_string(&file).unwrap();
        assert_eq!(text.lines().count(), 1, "{text}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_torn_multibyte_line_loses_only_itself() {
        let dir = temp("utf8");
        fs::create_dir_all(dir.join("sessions")).unwrap();
        let mut bytes = b"{\"session\":\"a\",\"at\":100}\n{\"session\":\"\xce".to_vec();
        bytes.extend_from_slice(b"\n{\"session\":\"b\",\"at\":5}\n");
        fs::write(dir.join("sessions/lean.jsonl"), bytes).unwrap();
        let tags = load(&dir);
        assert!(tags.is_tagged("a") && tags.is_tagged("b"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn broken_lines_are_skipped_and_latest_tag_wins() {
        let dir = temp("load");
        fs::create_dir_all(dir.join("sessions")).unwrap();
        fs::write(
            dir.join("sessions/lean.jsonl"),
            "{\"session\":\"a\",\"at\":100}\nnot json\n{\"session\":\"b\",\"at\":50}\n{\"session\":\"x\"",
        )
        .unwrap();
        fs::write(
            dir.join("sessions/slim.jsonl"),
            "{\"session\":\"a\",\"at\":200}\n",
        )
        .unwrap();
        let tags = load(&dir);
        assert_eq!(tags.at("a", 99), None);
        assert_eq!(tags.at("a", 150), Some("lean"));
        assert_eq!(tags.at("a", 250), Some("slim"));
        assert_eq!(tags.first("lean"), Some(50));
        assert!(!tags.is_tagged("x"));
        assert!(load(&dir.join("missing")).0.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}
