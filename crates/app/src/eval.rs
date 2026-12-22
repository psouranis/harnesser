use harnesser_core::ports::ApplyMode;
use harnesser_core::{Core, Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Suite {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub cases: Vec<Case>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Case {
    pub id: String,
    pub prompt: String,
    #[serde(default)]
    pub checks: Vec<Check>,
    #[serde(default)]
    pub fixture: Option<PathBuf>,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Check {
    Contains {
        value: String,
    },
    NotContains {
        value: String,
    },
    Equals {
        value: String,
    },
    MaxWords {
        value: usize,
    },
    ToolUsed {
        value: String,
    },
    ToolNotUsed {
        value: String,
    },
    /// Runs a command in the case work directory; passes on exit 0.
    Shell {
        value: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Tokens {
    pub input: u64,
    pub output: u64,
    pub reasoning: u64,
    pub cost: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CheckResult {
    pub check: String,
    pub passed: bool,
    pub detail: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CaseResult {
    pub id: String,
    pub run: usize,
    pub prompt: String,
    pub passed: bool,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub duration_ms: u128,
    pub session_id: Option<String>,
    pub output: String,
    pub tool_calls: Vec<String>,
    pub tool_call_count: usize,
    pub tokens: Tokens,
    pub checks: Vec<CheckResult>,
    pub stdout_path: PathBuf,
    pub stderr_path: PathBuf,
}

#[derive(Clone, Debug, Serialize)]
struct Manifest {
    protocol: u32,
    suite: String,
    suite_path: PathBuf,
    profile: String,
    model: Option<String>,
    opencode_version: String,
    started_at_unix: u64,
    repeat: usize,
    auto: bool,
    timeout_secs: u64,
    profile_dir: PathBuf,
    overrides_path: PathBuf,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EvalReport {
    pub suite: String,
    pub profile: String,
    pub model: Option<String>,
    pub started_at_unix: u64,
    pub duration_ms: u128,
    pub total: usize,
    pub passed: usize,
    pub failed: usize,
    pub tool_calls: usize,
    pub cases: Vec<CaseResult>,
    pub output_dir: PathBuf,
}

#[derive(Clone, Debug)]
struct Prepared {
    dest: PathBuf,
    env: BTreeMap<String, String>,
}

#[derive(Clone, Debug)]
struct Options {
    profile: String,
    model: Option<String>,
    repeat: usize,
    timeout_secs: u64,
    auto: bool,
    dry_run: bool,
    sandbox: bool,
    out: PathBuf,
}

pub fn run(core: &Core, args: &[String]) -> Result<EvalReport> {
    if args.first().map(String::as_str) != Some("run") {
        return Err(Error::InvalidInput(
            "usage: harn eval run <suite.json> [--profile id] [--model model] [--repeat n] [--timeout seconds] [--auto] [--sandbox] [--unsafe] [--out dir] [--dry-run]".to_string(),
        ));
    }
    let mut suite_path = None;
    let mut profile = None;
    let mut model = None;
    let mut repeat = 1usize;
    let mut timeout_secs = 300u64;
    let mut auto = false;
    let mut dry_run = false;
    let mut sandbox = false;
    let mut unsafe_ = false;
    let mut out = None;
    let mut index = 1;
    while index < args.len() {
        match args[index].as_str() {
            "--profile" => {
                index += 1;
                profile = args.get(index).cloned();
            }
            "--model" => {
                index += 1;
                model = args.get(index).cloned();
            }
            "--repeat" => {
                index += 1;
                repeat = args
                    .get(index)
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(1)
                    .max(1);
            }
            "--timeout" => {
                index += 1;
                timeout_secs = args
                    .get(index)
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(300)
                    .max(1);
            }
            "--out" => {
                index += 1;
                out = args.get(index).map(PathBuf::from);
            }
            "--auto" => auto = true,
            "--dry-run" => dry_run = true,
            "--sandbox" => sandbox = true,
            "--unsafe" => unsafe_ = true,
            other if other.starts_with("--") => {
                return Err(Error::InvalidInput(format!("unknown eval flag {other:?}")))
            }
            other => {
                if suite_path.is_some() {
                    return Err(Error::InvalidInput(format!(
                        "unexpected eval argument {other:?}"
                    )));
                }
                suite_path = Some(PathBuf::from(other));
            }
        }
        index += 1;
    }
    let suite_path = suite_path.ok_or_else(|| Error::InvalidInput("missing suite file".into()))?;
    let suite = load_suite(&suite_path)?;
    let profile = if let Some(profile) = profile {
        profile
    } else {
        core.profiles()?
            .first()
            .map(|profile| profile.id.clone())
            .ok_or_else(|| Error::InvalidInput("no profiles".into()))?
    };
    if core.running_for(&profile)?.is_some() {
        return Err(Error::InvalidInput(format!(
            "profile {profile} is running; stop it before evaluating it"
        )));
    }
    let selected = core.profile(&profile)?;
    let harness = core.harness_for(&selected.harness)?;
    if !harness.supports(harnesser_core::ports::Capability::Eval) {
        return Err(Error::InvalidInput(format!(
            "accuracy/speed evals are not supported by the {} harness",
            selected.harness
        )));
    }
    let stamp = now_unix();
    let suite_name = if suite.name.is_empty() {
        suite_path
            .file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or("suite")
            .to_string()
    } else {
        suite.name.clone()
    };
    let out = out.unwrap_or_else(|| {
        core.roots()
            .state_dir
            .join("evals")
            .join(format!("{stamp}-{suite_name}"))
    });
    let options = Options {
        profile,
        model,
        repeat,
        timeout_secs,
        auto,
        dry_run,
        sandbox,
        out,
    };
    if auto && !sandbox && !unsafe_ {
        return Err(Error::InvalidInput(
            "--auto runs model commands: pass --sandbox (bubblewrap, read-only home) or --unsafe"
                .into(),
        ));
    }
    execute(core, &suite, &suite_path, &suite_name, &options)
}

fn load_suite(path: &Path) -> Result<Suite> {
    let bytes = fs::read(path).map_err(|err| Error::io(format!("read {}", path.display()), err))?;
    if path.extension().and_then(|ext| ext.to_str()) == Some("jsonl") {
        let mut cases = Vec::new();
        for (index, line) in String::from_utf8_lossy(&bytes).lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let case: Case = serde_json::from_str(line).map_err(|err| Error::Json {
                context: format!("{} line {}", path.display(), index + 1),
                source: err,
            })?;
            cases.push(case);
        }
        return Ok(Suite {
            name: path
                .file_stem()
                .and_then(|name| name.to_str())
                .unwrap_or("suite")
                .to_string(),
            description: String::new(),
            cases,
        });
    }
    let value: Suite = serde_json::from_slice(&bytes)?;
    if value.cases.is_empty() {
        return Err(Error::InvalidInput(format!(
            "suite {} has no cases",
            path.display()
        )));
    }
    Ok(value)
}

fn execute(
    core: &Core,
    suite: &Suite,
    suite_path: &Path,
    suite_name: &str,
    options: &Options,
) -> Result<EvalReport> {
    let prepared = prepare(core, &options.profile, options.dry_run)?;
    let suite_dir = suite_path.parent().unwrap_or_else(|| Path::new("."));
    let started = now_unix();
    let start = Instant::now();
    if options.dry_run {
        for case in &suite.cases {
            for run in 1..=options.repeat {
                let work = options
                    .out
                    .join("cases")
                    .join(format!("{}-{run}", case.id))
                    .join("work");
                println!(
                    "dry-run: {} (profile {}, run {})",
                    case.id, options.profile, run
                );
                println!("  cwd: {}", work.display());
                println!("  env OPENCODE_CONFIG_DIR={}", prepared.dest.display());
                println!("  env OPENCODE_CONFIG={}", prepared.env["OPENCODE_CONFIG"]);
                println!("  prompt: {}", case.prompt);
            }
        }
        return Ok(EvalReport {
            suite: suite_name.to_string(),
            profile: options.profile.clone(),
            model: options.model.clone(),
            started_at_unix: started,
            duration_ms: start.elapsed().as_millis(),
            total: suite.cases.len() * options.repeat,
            passed: 0,
            failed: 0,
            tool_calls: 0,
            cases: Vec::new(),
            output_dir: options.out.clone(),
        });
    }
    fs::create_dir_all(&options.out)
        .map_err(|err| Error::io(format!("create {}", options.out.display()), err))?;
    let manifest = Manifest {
        protocol: 1,
        suite: suite_name.to_string(),
        suite_path: suite_path.to_path_buf(),
        profile: options.profile.clone(),
        model: options.model.clone(),
        opencode_version: opencode_version(),
        started_at_unix: started,
        repeat: options.repeat,
        auto: options.auto,
        timeout_secs: options.timeout_secs,
        profile_dir: prepared.dest.clone(),
        overrides_path: prepared.dest.join("overrides.json"),
    };
    let mut manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
    manifest_bytes.push(b'\n');
    fs::write(options.out.join("manifest.json"), manifest_bytes)
        .map_err(|err| Error::io("write manifest.json", err))?;
    let _ = fs::copy(suite_path, options.out.join("suite.json"));
    let mut results = Vec::new();
    let mut passed = 0;
    let mut failed = 0;
    let mut tool_calls = 0usize;
    for case in &suite.cases {
        for run in 1..=options.repeat {
            let case_dir = options.out.join("cases").join(format!("{}-{run}", case.id));
            let work = case_dir.join("work");
            fs::create_dir_all(&work)
                .map_err(|err| Error::io(format!("create {}", work.display()), err))?;
            if let Some(fixture) = &case.fixture {
                let source = if fixture.is_absolute() {
                    fixture.clone()
                } else {
                    suite_dir.join(fixture)
                };
                copy_tree(&source, &work)?;
            }
            let stdout_path = case_dir.join("stdout.jsonl");
            let stderr_path = case_dir.join("stderr.log");
            let outcome = run_case(
                &prepared,
                case,
                run,
                &work,
                &stdout_path,
                &stderr_path,
                options,
            )?;
            tool_calls += outcome.tool_call_count;
            if outcome.passed {
                passed += 1;
            } else {
                failed += 1;
            }
            results.push(outcome);
            let _ = write_case_result(&case_dir, results.last().unwrap());
        }
    }
    let report = EvalReport {
        suite: suite_name.to_string(),
        profile: options.profile.clone(),
        model: options.model.clone(),
        started_at_unix: started,
        duration_ms: start.elapsed().as_millis(),
        total: results.len(),
        passed,
        failed,
        tool_calls,
        cases: results,
        output_dir: options.out.clone(),
    };
    write_report(&report)?;
    Ok(report)
}

fn prepare(core: &Core, profile: &str, dry_run: bool) -> Result<Prepared> {
    let dest = core.roots().generated_dir(core.harness_id(), profile);
    if !dry_run {
        core.apply(profile, None, ApplyMode::Full)?;
    }
    let mut env = BTreeMap::new();
    env.insert(
        "OPENCODE_CONFIG_DIR".to_string(),
        dest.display().to_string(),
    );
    env.insert(
        "OPENCODE_CONFIG".to_string(),
        dest.join("overrides.json").display().to_string(),
    );
    env.insert("HARNESSER_PROFILE".to_string(), profile.to_string());
    Ok(Prepared { dest, env })
}

fn run_case(
    prepared: &Prepared,
    case: &Case,
    run: usize,
    work: &Path,
    stdout_path: &Path,
    stderr_path: &Path,
    options: &Options,
) -> Result<CaseResult> {
    let program =
        std::env::var("HARNESSER_OPENCODE_BIN").unwrap_or_else(|_| "opencode".to_string());
    let mut sandbox_home = None;
    let mut command = if options.sandbox {
        let home = work.parent().unwrap_or(work).join("sandbox-home");
        let _ = fs::create_dir_all(home.join(".local/share/opencode"));
        // bubblewrap needs absolute paths even when --out is relative.
        let work_abs = work.canonicalize().unwrap_or_else(|_| work.to_path_buf());
        let home_abs = home.canonicalize().unwrap_or_else(|_| home.clone());
        sandbox_home = Some(home_abs.clone());
        let mut command = Command::new("bwrap");
        command.args([
            "--ro-bind",
            "/",
            "/",
            "--dev",
            "/dev",
            "--proc",
            "/proc",
            "--tmpfs",
            "/tmp",
            "--bind",
        ]);
        command.arg(&work_abs);
        command.arg(&work_abs);
        command.arg("--bind");
        command.arg(&home_abs);
        command.arg(&home_abs);
        command.arg("--chdir");
        command.arg(&work_abs);
        command.arg("--");
        command.arg(&program);
        command
    } else {
        let mut command = Command::new(&program);
        command.current_dir(work);
        command
    };
    if let Some(home) = &sandbox_home {
        command.env("HOME", home);
    }
    command.args(["run", "--standalone", "--format", "json", "--archived"]);
    command.args(["--title", &format!("eval {} #{}", case.id, run)]);
    if let Some(model) = &options.model {
        command.args(["--model", model]);
    }
    if options.auto {
        command.arg("--auto");
    }
    command.arg(&case.prompt);
    command.envs(&prepared.env);
    command.env(harnesser_opencode::tags::NO_TAG, "1");
    command.env_remove("OPENCODE_CONFIG_CONTENT");
    command.env_remove("OPENCODE_CLI_CONFIG_CONTENT");
    let stdout = File::create(stdout_path)
        .map_err(|err| Error::io(format!("create {}", stdout_path.display()), err))?;
    let stderr = File::create(stderr_path)
        .map_err(|err| Error::io(format!("create {}", stderr_path.display()), err))?;
    command.stdout(Stdio::from(stdout));
    command.stderr(Stdio::from(stderr));
    let start = Instant::now();
    let mut child = command
        .spawn()
        .map_err(|err| Error::io(format!("start {program}"), err))?;
    let timeout = Duration::from_secs(case.timeout_secs.unwrap_or(options.timeout_secs));
    let mut timed_out = false;
    let exit_code = loop {
        if let Some(status) = child
            .try_wait()
            .map_err(|err| Error::io("wait for eval process", err))?
        {
            break status.code();
        }
        if start.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            timed_out = true;
            break None;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let stdout = fs::read_to_string(stdout_path).unwrap_or_default();
    let parsed = parse_events(&stdout);
    let checks = evaluate_checks(case, &parsed, work);
    let passed = !timed_out && exit_code == Some(0) && checks.iter().all(|check| check.passed);
    if options.sandbox {
        // The private HOME holds npm/opencode caches; it is scratch, not evidence.
        if let Some(parent) = work.parent() {
            let _ = fs::remove_dir_all(parent.join("sandbox-home"));
        }
    }
    Ok(CaseResult {
        id: case.id.clone(),
        run,
        prompt: case.prompt.clone(),
        passed,
        exit_code,
        timed_out,
        duration_ms: start.elapsed().as_millis(),
        session_id: parsed.session_id,
        tokens: parsed.tokens,
        output: parsed.output,
        tool_call_count: parsed.calls.len(),
        tool_calls: parsed.tools,
        checks,
        stdout_path: stdout_path.to_path_buf(),
        stderr_path: stderr_path.to_path_buf(),
    })
}

#[derive(Default)]
struct Parsed {
    session_id: Option<String>,
    output: String,
    tools: Vec<String>,
    /// Every tool invocation, in order (duplicates kept).
    calls: Vec<String>,
    tokens: Tokens,
}

fn parse_events(text: &str) -> Parsed {
    let mut parsed = Parsed::default();
    let mut tools = BTreeSet::new();
    let mut calls = Vec::new();
    let mut tokens = Tokens::default();
    let mut last_text = String::new();
    let mut all_text = String::new();
    for line in text.lines() {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if parsed.session_id.is_none() {
            if let Some(session) = value.get("sessionID").and_then(Value::as_str) {
                parsed.session_id = Some(session.to_string());
            }
        }
        let event_type = value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let part = value.get("part").unwrap_or(&Value::Null);
        if event_type == "text" {
            if let Some(text) = part.get("text").and_then(Value::as_str) {
                last_text = text.to_string();
                all_text.push_str(text);
                all_text.push('\n');
            }
        }
        if event_type == "step_finish" {
            if let Some(usage) = part.get("tokens") {
                tokens.input += usage.get("input").and_then(Value::as_u64).unwrap_or(0);
                tokens.output += usage.get("output").and_then(Value::as_u64).unwrap_or(0);
                tokens.reasoning += usage.get("reasoning").and_then(Value::as_u64).unwrap_or(0);
            }
            tokens.cost += part.get("cost").and_then(Value::as_f64).unwrap_or(0.0);
        }
        if event_type.contains("tool") {
            if let Some(tool) = part.get("tool").and_then(Value::as_str) {
                tools.insert(tool.to_string());
                calls.push(tool.to_string());
            }
            if let Some(tool) = part.get("name").and_then(Value::as_str) {
                tools.insert(tool.to_string());
            }
        }
    }
    parsed.output = if last_text.is_empty() {
        all_text.trim().to_string()
    } else {
        last_text
    };
    parsed.tools = tools.into_iter().collect();
    parsed.calls = calls;
    parsed.tokens = tokens;
    parsed
}

fn evaluate_checks(case: &Case, parsed: &Parsed, work: &Path) -> Vec<CheckResult> {
    case.checks
        .iter()
        .map(|check| {
            let (name, passed, detail) = match check {
                Check::Contains { value } => (
                    "contains",
                    parsed.output.contains(value),
                    format!("output contains {value:?}"),
                ),
                Check::NotContains { value } => (
                    "not_contains",
                    !parsed.output.contains(value),
                    format!("output does not contain {value:?}"),
                ),
                Check::Equals { value } => (
                    "equals",
                    parsed.output.trim() == value.trim(),
                    format!("output equals {value:?}"),
                ),
                Check::MaxWords { value } => {
                    let count = parsed.output.split_whitespace().count();
                    (
                        "max_words",
                        count <= *value,
                        format!("{count} words, max {value}"),
                    )
                }
                Check::ToolUsed { value } => {
                    let used = parsed.tools.iter().any(|tool| tool.contains(value));
                    ("tool_used", used, format!("tool {value:?} was used"))
                }
                Check::ToolNotUsed { value } => {
                    let used = parsed.tools.iter().any(|tool| tool.contains(value));
                    (
                        "tool_not_used",
                        !used,
                        format!("tool {value:?} was not used"),
                    )
                }
                Check::Shell { value } => {
                    let output = std::process::Command::new("sh")
                        .arg("-c")
                        .arg(value)
                        .current_dir(work)
                        .output();
                    match output {
                        Ok(output) if output.status.success() => {
                            ("shell", true, format!("`{value}` passed"))
                        }
                        Ok(output) => {
                            let stderr = String::from_utf8_lossy(&output.stderr);
                            (
                                "shell",
                                false,
                                format!(
                                    "`{value}` failed: {}",
                                    stderr.lines().next().unwrap_or("no output")
                                ),
                            )
                        }
                        Err(err) => ("shell", false, format!("`{value}` could not run: {err}")),
                    }
                }
            };
            CheckResult {
                check: name.to_string(),
                passed,
                detail,
            }
        })
        .collect()
}

fn write_case_result(dir: &Path, result: &CaseResult) -> Result<()> {
    let mut bytes = serde_json::to_vec_pretty(result)?;
    bytes.push(b'\n');
    fs::write(dir.join("result.json"), bytes)
        .map_err(|err| Error::io(format!("write {}", dir.display()), err))
}

fn write_report(report: &EvalReport) -> Result<()> {
    let mut bytes = serde_json::to_vec_pretty(report)?;
    bytes.push(b'\n');
    fs::write(report.output_dir.join("report.json"), bytes)
        .map_err(|err| Error::io("write report.json", err))?;
    let mut summary = String::new();
    summary.push_str(&format!(
        "# Eval: {}\n\nProfile: `{}`  Model: `{}`  Total: {}  Passed: {}  Failed: {}\n\n",
        report.suite,
        report.profile,
        report.model.as_deref().unwrap_or("profile default"),
        report.total,
        report.passed,
        report.failed
    ));
    for case in &report.cases {
        summary.push_str(&format!(
            "- {} run {}: **{}** (exit {:?}, {} ms)\n",
            case.id,
            case.run,
            if case.passed { "PASS" } else { "FAIL" },
            case.exit_code,
            case.duration_ms
        ));
        summary.push_str(&format!("  tool calls: {}\n", case.tool_call_count));
        for check in &case.checks {
            summary.push_str(&format!(
                "  - {}: {} — {}\n",
                check.check,
                if check.passed { "ok" } else { "fail" },
                check.detail
            ));
        }
    }
    fs::write(report.output_dir.join("summary.md"), summary)
        .map_err(|err| Error::io("write summary.md", err))
}

pub fn compare(dirs: &[String]) -> Result<()> {
    println!(
        "{:<10} {:>4} {:>7} {:>9} {:>8} {:>10}",
        "profile", "runs", "passed", "calls/run", "time/run", "tokens/run"
    );
    for dir in dirs {
        let path = Path::new(dir).join("report.json");
        let bytes =
            fs::read(&path).map_err(|err| Error::io(format!("read {}", path.display()), err))?;
        let report: EvalReport = serde_json::from_slice(&bytes)?;
        let distinct: BTreeSet<&str> = report.cases.iter().map(|case| case.id.as_str()).collect();
        let runs = if distinct.is_empty() {
            1
        } else {
            (report.cases.len() / distinct.len()).max(1)
        };
        let tokens: u64 = report.cases.iter().map(|case| case.tokens.input).sum();
        println!(
            "{:<10} {:>4} {:>4}/{:<2} {:>9.1} {:>7.1}s {:>10.1}",
            report.profile,
            runs,
            report.passed,
            report.total,
            report.tool_calls as f64 / runs as f64,
            report.duration_ms as f64 / 1000.0 / runs as f64,
            tokens as f64 / runs as f64
        );
    }
    Ok(())
}

pub fn print_report(report: &EvalReport) {
    println!(
        "{} · profile {} · {} passed, {} failed · {} tool calls · {}",
        report.suite,
        report.profile,
        report.passed,
        report.failed,
        report.tool_calls,
        report.output_dir.display()
    );
    for case in &report.cases {
        println!(
            "{} {} #{} ({} ms · {} tool calls)",
            if case.passed { "PASS" } else { "FAIL" },
            case.id,
            case.run,
            case.duration_ms,
            case.tool_call_count
        );
        for check in &case.checks {
            if !check.passed {
                println!("  {}: {}", check.check, check.detail);
            }
        }
    }
}

fn copy_tree(source: &Path, destination: &Path) -> Result<()> {
    let metadata =
        fs::metadata(source).map_err(|err| Error::io(format!("stat {}", source.display()), err))?;
    if metadata.is_dir() {
        fs::create_dir_all(destination)
            .map_err(|err| Error::io(format!("create {}", destination.display()), err))?;
        for entry in fs::read_dir(source)
            .map_err(|err| Error::io(format!("read {}", source.display()), err))?
        {
            let entry = entry.map_err(|err| Error::io("read fixture", err))?;
            copy_tree(&entry.path(), &destination.join(entry.file_name()))?;
        }
    } else {
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| Error::io(format!("create {}", parent.display()), err))?;
        }
        fs::copy(source, destination)
            .map_err(|err| Error::io(format!("copy {}", source.display()), err))?;
    }
    Ok(())
}

fn opencode_version() -> String {
    let program =
        std::env::var("HARNESSER_OPENCODE_BIN").unwrap_or_else(|_| "opencode".to_string());
    Command::new(program)
        .arg("--version")
        .output()
        .ok()
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "unknown".to_string())
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn case() -> Case {
        Case {
            id: "c1".into(),
            prompt: "Reply OK".into(),
            checks: vec![
                Check::Contains { value: "OK".into() },
                Check::ToolNotUsed {
                    value: "shell".into(),
                },
            ],
            fixture: None,
            timeout_secs: None,
        }
    }

    #[test]
    fn parses_text_and_tool_events() {
        let raw = r#"{"type":"step_start","sessionID":"ses_1"}
{"type":"text","part":{"type":"text","text":"OK"}}
{"type":"tool_use","part":{"type":"tool","tool":"shell"}}
{"type":"step_finish","part":{"tokens":{"input":10,"output":2,"reasoning":1},"cost":0.5}}
"#;
        let parsed = parse_events(raw);
        assert_eq!(parsed.session_id.as_deref(), Some("ses_1"));
        assert_eq!(parsed.output, "OK");
        assert_eq!(parsed.tools, vec!["shell"]);
        assert_eq!(parsed.calls, vec!["shell"]);
        let checks = evaluate_checks(&case(), &parsed, std::path::Path::new("."));
        assert_eq!(parsed.tokens.input, 10);
        assert_eq!(parsed.tokens.output, 2);
        assert!(checks[0].passed);
        assert!(!checks[1].passed);
    }

    #[test]
    fn loads_a_suite() {
        let temp = std::env::temp_dir().join(format!("harnesser-eval-{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp);
        fs::create_dir_all(&temp).unwrap();
        let path = temp.join("suite.json");
        fs::write(
            &path,
            r#"{"name":"x","cases":[{"id":"a","prompt":"p","checks":[]}]}"#,
        )
        .unwrap();
        let suite = load_suite(&path).unwrap();
        assert_eq!(suite.cases.len(), 1);
        let _ = fs::remove_dir_all(&temp);
    }
}
