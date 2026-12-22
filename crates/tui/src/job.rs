//! Slow work that runs beside the UI: live measurements, prompt captures, and
//! cloning OpenCode's source.

use crate::reader::SourceView;
use crate::{text, App, Mode};
use harnesser_core::ports::Capability;
use harnesser_core::Core;
use harnesser_opencode::{
    context, implsrc, preview, prompt, prune, usage, verify, OpenCodeHarness,
};
use harnesser_pi::PiHarness;
use std::sync::atomic::AtomicBool;
use std::sync::{mpsc, Arc, Mutex};
use std::time::Instant;

pub struct Job {
    pub label: String,
    pub since: Instant,
    done: mpsc::Receiver<Done>,
}

enum Done {
    Measured(context::Measurement),
    Text {
        title: String,
        note: String,
        text: String,
    },
    /// A session's assembled prompt, filtered for this profile when it lands.
    Prompt {
        session: String,
        data: serde_json::Value,
        full: bool,
    },
    Failed(String),
}

pub struct CloneRun {
    message: String,
    result: Option<Result<String, String>>,
    tool: String,
}

/// One line per call, under the session it belongs to.
pub fn list_calls(calls: &[usage::Call], now: u64) -> String {
    let mut out = String::new();
    let mut session = None;
    for call in calls {
        if session != Some(&call.session) {
            let title = match call.session.as_str() {
                "" => "Untitled session",
                title => title,
            };
            let gap = if session.is_some() { "\n" } else { "" };
            out.push_str(&format!("{gap}# {title}\n"));
            session = Some(&call.session);
        }
        let status = match call.status.as_str() {
            "completed" => "",
            "error" => "failed",
            status => status,
        };
        let time = call.ms.map(text::duration).unwrap_or_default();
        out.push_str(&format!(
            "{:>9}  {time:>6}  {status:<7} {}\n",
            text::ago(call.at, now),
            call.input
        ));
    }
    out
}

impl App<'_> {
    fn start(
        &mut self,
        label: String,
        work: impl FnOnce(&Core) -> harnesser_core::Result<Done> + Send + 'static,
    ) {
        if let Some(job) = &self.job {
            let label = job.label.clone();
            return self.say(format!("{label} is still running"));
        }
        let (send, done) = mpsc::channel();
        let roots = self.core.roots().clone();
        std::thread::spawn(move || {
            let result = match Core::with_harnesses(
                roots,
                vec![Box::new(OpenCodeHarness), Box::new(PiHarness)],
            ) {
                Ok(core) => work(&core),
                Err(err) => Err(err),
            }
            .unwrap_or_else(|err| Done::Failed(err.to_string()));
            let _ = send.send(result);
        });
        self.status.clear();
        self.job = Some(Job {
            label,
            since: Instant::now(),
            done,
        });
    }

    #[cfg(test)]
    pub fn start_fake_job(&mut self, title: &str, text: &str) {
        let (title, text) = (title.to_string(), text.to_string());
        self.start("Testing".to_string(), move |_| {
            Ok(Done::Text {
                title,
                note: String::new(),
                text,
            })
        });
    }

    pub fn start_measure(&mut self) {
        if !self.supports(Capability::Context) {
            self.fail(format!(
                "{} is not supported by this profile's harness",
                Capability::Context.label()
            ));
            return;
        }
        if !self.save_if_changed() {
            return;
        }
        let id = self.profile_id.clone();
        self.start(format!("Measuring {id} with one live turn"), move |core| {
            let measured = context::measure(core, &id)?;
            context::save(core, &measured)?;
            Ok(Done::Measured(measured))
        });
    }

    pub fn start_verify(&mut self) {
        if !self.supports(Capability::Verify) {
            self.fail(format!(
                "{} is not supported by this profile's harness",
                Capability::Verify.label()
            ));
            return;
        }
        if !self.save_if_changed() {
            return;
        }
        let id = self.profile_id.clone();
        self.start(format!("Checking {id} with one live turn"), move |core| {
            Ok(Done::Text {
                title: format!("What {id} really sends"),
                note: "Captured from one live turn".to_string(),
                text: verify::report(core, &id)?,
            })
        });
    }

    pub fn start_agent_prompt(&mut self, agent: String) {
        if !self.supports(Capability::Preview) {
            self.fail(format!(
                "{} is not supported by this profile's harness",
                Capability::Preview.label()
            ));
            return;
        }
        if !self.save_if_changed() {
            return;
        }
        let id = self.profile_id.clone();
        self.start(format!("Capturing the {agent} prompt"), move |core| {
            Ok(Done::Text {
                title: format!("Prompt for {agent}"),
                note: format!("Exact system text and tools in {id}. Nothing was sent to a model"),
                text: preview::capture(core, &id, &agent)?.render(false),
            })
        });
    }

    /// Reads past sessions without getting in the way: no spinner, and the
    /// old numbers stay until the new ones arrive.
    pub fn start_usage(&mut self) {
        if !self.supports(Capability::Usage) {
            self.owned = Some(Ok(usage::Owned::default()));
            return;
        }
        let (send, done) = mpsc::channel();
        let database = usage::database(&self.core.roots().home);
        let state = self.core.roots().state_dir.clone();
        std::thread::spawn(move || {
            let now = harnesser_core::util::now_unix();
            let tags = harnesser_opencode::tags::load(&state);
            let found = usage::read_owned(&database, prune::WINDOW_DAYS, now, &tags);
            let _ = send.send(found.map_err(|err| err.to_string()));
        });
        self.usage_run = Some(done);
    }

    pub fn poll_usage(&mut self) {
        let Some(run) = &self.usage_run else {
            return;
        };
        match run.try_recv() {
            Ok(found) => self.owned = Some(found),
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.owned = Some(Err("Reading past sessions stopped unexpectedly".to_string()));
            }
        }
        self.usage_run = None;
    }

    pub fn start_calls(&mut self, kind: usage::Kind, name: String) {
        if !self.supports(Capability::Usage) {
            self.fail(format!(
                "{} is not supported by this profile's harness",
                Capability::Usage.label()
            ));
            return;
        }
        let database = usage::database(&self.core.roots().home);
        self.start(format!("Reading the latest {name} calls"), move |_| {
            let calls = usage::recent(&database, kind, &name, 200)?;
            Ok(Done::Text {
                title: format!("Latest {name} calls"),
                note: format!(
                    "{} calls, newest first. Common secrets are masked",
                    calls.len()
                ),
                text: list_calls(&calls, harnesser_core::util::now_unix()),
            })
        });
    }

    pub fn start_prompt(&mut self, full: bool) {
        if !self.supports(Capability::Prompt) {
            self.fail(format!(
                "{} is not supported by this profile's harness",
                Capability::Prompt.label()
            ));
            return;
        }
        self.start("Reading the latest prompt".to_string(), move |_| {
            let session = prompt::resolve(None)?;
            let data = prompt::fetch(&session)?;
            Ok(Done::Prompt {
                session,
                data,
                full,
            })
        });
    }

    /// Results wait until you are back on the main screen, so they never
    /// replace something you are typing or reading.
    pub fn poll_job(&mut self) {
        if self.mode != Mode::Normal {
            return;
        }
        let Some(job) = &self.job else {
            return;
        };
        let done = match job.done.try_recv() {
            Ok(done) => done,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                Done::Failed(format!("{} stopped unexpectedly", job.label))
            }
        };
        self.job = None;
        self.finish(done);
    }

    fn finish(&mut self, done: Done) {
        match done {
            Done::Failed(message) => self.fail(message),
            Done::Measured(measured) => {
                let before = self.bar();
                self.say(format!(
                    "{} measures {} tokens",
                    measured.profile,
                    crate::text::thousands(measured.measured_prompt)
                ));
                self.measures.insert(measured.profile.clone(), measured);
                self.mcp_weight = self.measure_mcp();
                self.animate(before);
            }
            Done::Text { title, note, text } => self.read_text(title, note, text),
            Done::Prompt {
                session,
                mut data,
                full,
            } => {
                let text = if full {
                    self.filter_assembly(&mut data);
                    let mut text = prompt::full(&data);
                    let injected = self.injected_blocks();
                    if !injected.is_empty() {
                        text.push_str("\n\n===== plugin injections =====\n");
                        text.push_str("(taken from each plugin's own code)\n");
                        text.push_str(&injected);
                    }
                    text
                } else {
                    match prompt::base(&data) {
                        Some(text) => text.to_string(),
                        None => return self.fail("That session has no assembled prompt yet"),
                    }
                };
                let title = if full {
                    "Assembled prompt"
                } else {
                    "Base system prompt"
                };
                self.read_text(title.to_string(), format!("From session {session}"), text);
            }
        }
    }

    fn read_text(&mut self, title: String, note: String, text: String) {
        self.source = Some(SourceView::text(title, note, text));
        self.mode = Mode::Source;
    }

    pub fn start_clone(&mut self, tool: String) {
        let run = Arc::new(Mutex::new(CloneRun {
            message: "Cloning OpenCode".to_string(),
            result: None,
            tool,
        }));
        let cancel = Arc::new(AtomicBool::new(false));
        let (shared, stop) = (run.clone(), cancel.clone());
        std::thread::spawn(move || {
            let mut report = |line: String| {
                let percent = line
                    .split_whitespace()
                    .rev()
                    .find_map(|word| word.strip_suffix('%')?.parse::<u8>().ok());
                if let (Ok(mut run), Some(percent)) = (shared.lock(), percent) {
                    run.message = format!("Cloning OpenCode, {percent}%. Esc stops it");
                }
            };
            let result = implsrc::clone_upstream_with(&mut report, &stop);
            if let Ok(mut run) = shared.lock() {
                run.result = Some(result);
            }
        });
        self.clone_run = Some(run);
        self.clone_cancel = Some(cancel);
    }

    pub fn poll_clone(&mut self) {
        let Some(run) = self.clone_run.clone() else {
            return;
        };
        let Ok(mut run) = run.lock() else {
            return;
        };
        if self.mode != Mode::Normal {
            return;
        }
        let Some(result) = run.result.take() else {
            self.status = run.message.clone();
            self.failed = false;
            return;
        };
        self.clone_run = None;
        self.clone_cancel = None;
        match result {
            Ok(_) => {
                self.status.clear();
                self.open_tool_source(&run.tool);
            }
            Err(err) => self.fail(err),
        }
    }
}
