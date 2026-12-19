//! Pure support for the opt-in real-desktop benchmark runner.
//!
//! This module contains no platform code: CLI parsing, session gating,
//! metric types, structural screen-change evidence, Markdown/JSON rendering,
//! and an in-memory mock host used by `--mock` and tests. The Linux example
//! (`app/linux/examples/real_bench.rs`) implements [`BenchHost`] over the real
//! desktop host and adds the scratch-editor/model-probe integration.

use crate::ears::base64;
use crate::guard::{self, Action as GateAction, Context as GateContext, Risk};
use crate::perception::{self, DiffOptions};
use crate::policy::{ApprovalScope, PermissionStore};
use crate::progress::ProgressLedger;
use crate::run::{Act, Spot};
use crate::words::{How, Item, Row, Screen, make_list_for};
use serde::Serialize;
use serde_json::json;
use std::io::Cursor;
use std::time::Instant;

/// Environment variables recognized by the CLI parser.
pub const MODEL_PORT_ENV: &str = "SWOOPLET_BENCH_MODEL_PORT";
pub const MODEL_KEY_ENV: &str = "SWOOPLET_BENCH_MODEL_KEY";
pub const SCRATCH_EDITOR_ENV: &str = "SWOOPLET_BENCH_SCRATCH_EDITOR";

/// One generic scenario in the real-desktop benchmark.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScenarioSpec {
    pub name: &'static str,
    pub description: &'static str,
}

pub const SCENARIOS: [ScenarioSpec; 4] = [
    ScenarioSpec {
        name: "snapshot_timing",
        description: "Measure AT-SPI screen snapshot and screenshot latency and verify a decodable frame.",
    },
    ScenarioSpec {
        name: "scratch_window_roundtrip",
        description: "Open a temporary editor document if available, then type, undo and scroll with screen-change evidence.",
    },
    ScenarioSpec {
        name: "permission_interruption_dry_run",
        description: "Exercise the structural permission gate, scoped grant store and interruption checkpoint without host actions.",
    },
    ScenarioSpec {
        name: "local_model_probe",
        description: "If configured, make one read-only local model action request over the current screen list and record call metrics.",
    },
];

pub fn scenario_names() -> Vec<&'static str> {
    SCENARIOS.iter().map(|s| s.name).collect()
}

pub fn scenario_description(name: &str) -> Option<&'static str> {
    SCENARIOS.iter().find(|s| s.name == name).map(|s| s.description)
}

/// Execution mode. The safe default is a dry run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    DryRun,
    Mock,
    Real,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::DryRun => "dry-run",
            Mode::Mock => "mock",
            Mode::Real => "real",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputFormat {
    Json,
    Markdown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelEndpoint {
    pub port: u16,
    pub key: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub mode: Mode,
    pub format: OutputFormat,
    pub model: Option<ModelEndpoint>,
    pub scratch_editor: Option<String>,
    pub scenarios: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Help,
    List,
    Run(Config),
}

pub fn usage() -> String {
    let names = scenario_names().join(", ");
    format!(
        "usage: real_bench [--dry-run|--mock|--real] [--json|--markdown]\n\
         \x20                 [--model-port PORT] [--model-key KEY]\n\
         \x20                 [--scratch-editor PROGRAM] [--list] [scenario ...]\n\
         scenarios: {names}\n\n\
         \x20 --dry-run         safe default: print the plan/session gate; no host actions or model calls\n\
         \x20 --mock            run the scenarios against an in-memory host; no display, network or model\n\
         \x20 --real            opt-in real Linux desktop run (requires X11 or Wayland session)\n\
         \x20 --json            machine-readable JSON output\n\
         \x20 --markdown        human-readable Markdown output (default)\n\
         \x20 --model-port P    local llama-server/completion port on 127.0.0.1\n\
         \x20                   (env {MODEL_PORT_ENV})\n\
         \x20 --model-key K     optional bearer key for the local endpoint (env {MODEL_KEY_ENV})\n\
         \x20 --scratch-editor  program to open the temporary scratch document\n\
         \x20                   (env {SCRATCH_EDITOR_ENV})\n\
         \x20 --list            list scenario names\n\
         \x20 -h, --help        show this help\n"
    )
}

fn next_value(args: &[String], i: &mut usize, name: &str) -> Result<String, String> {
    let value = args
        .get(*i)
        .ok_or_else(|| format!("{name} needs a value\n{}", usage()))?;
    *i += 1;
    Ok(value.clone())
}

fn parse_port(raw: &str) -> Result<u16, String> {
    let port: u16 = raw
        .trim()
        .parse()
        .map_err(|_| format!("model port is not a valid port: {raw:?}"))?;
    if port == 0 {
        return Err("model port must be between 1 and 65535".into());
    }
    Ok(port)
}

fn env_nonempty(env: &dyn Fn(&str) -> Option<String>, key: &str) -> Option<String> {
    env(key).map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

/// Parse CLI arguments plus environment fallbacks. Pure and testable.
pub fn parse_args(
    args: &[String],
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<Command, String> {
    let mut mode: Option<Mode> = None;
    let mut format: Option<OutputFormat> = None;
    let mut list = false;
    let mut positional: Vec<String> = Vec::new();
    let mut cli_port: Option<u16> = None;
    let mut cli_key: Option<String> = None;
    let mut cli_editor: Option<String> = None;

    let mut i = 0;
    let mut only_positional = false;
    while i < args.len() {
        let arg = args[i].clone();
        i += 1;
        if only_positional {
            positional.push(arg);
            continue;
        }
        match arg.as_str() {
            "--" => only_positional = true,
            "-h" | "--help" => return Ok(Command::Help),
            "--list" => list = true,
            "--json" => {
                if format == Some(OutputFormat::Markdown) {
                    return Err("choose only one of --json and --markdown".into());
                }
                format = Some(OutputFormat::Json);
            }
            "--markdown" => {
                if format == Some(OutputFormat::Json) {
                    return Err("choose only one of --json and --markdown".into());
                }
                format = Some(OutputFormat::Markdown);
            }
            "--dry-run" | "--mock" | "--real" => {
                let next = match arg.as_str() {
                    "--dry-run" => Mode::DryRun,
                    "--mock" => Mode::Mock,
                    _ => Mode::Real,
                };
                if let Some(prev) = mode.filter(|m| *m != next) {
                    return Err(format!(
                        "choose only one mode (already chose --{}, then {arg})",
                        prev.as_str()
                    ));
                }
                mode = Some(next);
            }
            "--model-port" => {
                let v = next_value(args, &mut i, "--model-port")?;
                cli_port = Some(parse_port(&v)?);
            }
            "--model-key" => {
                cli_key = Some(next_value(args, &mut i, "--model-key")?);
            }
            "--scratch-editor" => {
                let v = next_value(args, &mut i, "--scratch-editor")?;
                if v.trim().is_empty() {
                    return Err("--scratch-editor needs a non-empty program".into());
                }
                cli_editor = Some(v);
            }
            other if other.starts_with("--model-port=") => {
                cli_port = Some(parse_port(&other["--model-port=".len()..])?);
            }
            other if other.starts_with("--model-key=") => {
                cli_key = Some(other["--model-key=".len()..].to_string());
            }
            other if other.starts_with("--scratch-editor=") => {
                let v = &other["--scratch-editor=".len()..];
                if v.trim().is_empty() {
                    return Err("--scratch-editor needs a non-empty program".into());
                }
                cli_editor = Some(v.to_string());
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown option: {other}\n{}", usage()));
            }
            other => positional.push(other.to_string()),
        }
    }

    if list {
        return Ok(Command::List);
    }

    let env_port = match env_nonempty(env, MODEL_PORT_ENV) {
        Some(raw) => Some(parse_port(&raw)?),
        None => None,
    };
    let port = cli_port.or(env_port);
    if cli_key.is_some() && port.is_none() {
        return Err(format!(
            "--model-key needs --model-port or {MODEL_PORT_ENV}"
        ));
    }
    let env_key = env_nonempty(env, MODEL_KEY_ENV).unwrap_or_default();
    let model = port.map(|port| ModelEndpoint {
        port,
        key: cli_key.clone().unwrap_or(env_key),
    });

    let scratch_editor = cli_editor.or_else(|| env_nonempty(env, SCRATCH_EDITOR_ENV));

    let scenarios = if positional.is_empty() {
        scenario_names().into_iter().map(str::to_string).collect()
    } else {
        for name in &positional {
            if !SCENARIOS.iter().any(|s| s.name == name) {
                return Err(format!("unknown scenario: {name}\n{}", usage()));
            }
        }
        positional
    };

    Ok(Command::Run(Config {
        mode: mode.unwrap_or(Mode::DryRun),
        format: format.unwrap_or(OutputFormat::Markdown),
        model,
        scratch_editor,
        scenarios,
    }))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SessionGate {
    pub available: bool,
    pub kind: String,
    pub reason: String,
}

/// Gate real GUI execution on a Linux desktop session from environment data.
pub fn check_session(env: &dyn Fn(&str) -> Option<String>) -> SessionGate {
    let xdg = env_nonempty(env, "XDG_SESSION_TYPE").map(|s| s.to_ascii_lowercase());
    let wayland_display = env_nonempty(env, "WAYLAND_DISPLAY");
    let display = env_nonempty(env, "DISPLAY");

    let wayland = xdg.as_deref() == Some("wayland")
        || (xdg.is_none() && wayland_display.is_some());
    let x11 = xdg.as_deref() == Some("x11") || (xdg.is_none() && display.is_some() && wayland_display.is_none());

    if wayland {
        return if wayland_display.is_some() {
            SessionGate {
                available: true,
                kind: "wayland".into(),
                reason: "Wayland desktop session detected (WAYLAND_DISPLAY is set)".into(),
            }
        } else {
            SessionGate {
                available: false,
                kind: "wayland".into(),
                reason: "gated: Wayland session has no WAYLAND_DISPLAY".into(),
            }
        };
    }
    if x11 {
        return if display.is_some() {
            SessionGate {
                available: true,
                kind: "x11".into(),
                reason: "X11 desktop session detected (DISPLAY is set)".into(),
            }
        } else {
            SessionGate {
                available: false,
                kind: "x11".into(),
                reason: "gated: X11 session has no DISPLAY".into(),
            }
        };
    }
    let reason = match xdg {
        Some(kind) if kind != "tty" => format!(
            "gated: unsupported session type {kind:?} (DISPLAY/WAYLAND_DISPLAY not detected)"
        ),
        _ => "gated: no Linux desktop session (DISPLAY and WAYLAND_DISPLAY are unset)".into(),
    };
    SessionGate {
        available: false,
        kind: "unknown".into(),
        reason,
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ChangeEvidence {
    pub label: String,
    pub checked: bool,
    pub screen_changed: bool,
    pub pixel_changed: bool,
    pub structural_changed: bool,
    pub changed_pixels: usize,
    pub changed_fraction: f64,
    pub before_fingerprint: String,
    pub after_fingerprint: String,
}

/// Compare two base64 screenshots and two structural screens. Pure.
pub fn screen_change_evidence(
    label: &str,
    before_shot: &str,
    after_shot: &str,
    before: &Screen,
    after: &Screen,
) -> Result<ChangeEvidence, String> {
    let before_fingerprint = perception::fingerprint_base64(before_shot)
        .map_err(|e| format!("before screenshot could not be decoded: {e}"))?;
    let after_fingerprint = perception::fingerprint_base64(after_shot)
        .map_err(|e| format!("after screenshot could not be decoded: {e}"))?;
    let diff = perception::diff_base64(before_shot, after_shot, DiffOptions::default())
        .map_err(|e| format!("screenshots could not be compared: {e}"))?;
    let structural_changed =
        perception::structural_signature(before) != perception::structural_signature(after);
    let pixel_changed = diff.changed_pixels > 0;
    Ok(ChangeEvidence {
        label: label.to_string(),
        checked: true,
        screen_changed: pixel_changed || structural_changed,
        pixel_changed,
        structural_changed,
        changed_pixels: diff.changed_pixels,
        changed_fraction: diff.changed_fraction,
        before_fingerprint,
        after_fingerprint,
    })
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct ModelProbe {
    pub calls: u64,
    pub failures: u64,
    pub total_ms: f64,
    pub avg_ms: f64,
    pub valid_actions: usize,
    pub error: Option<String>,
    pub note: Option<String>,
}

/// Host operations the real-desktop scenarios need. Implemented by the Linux
/// example over `swooplet_linux::Linux`, and by [`MockBenchHost`] for tests and
/// `--mock` runs.
pub trait BenchHost {
    fn screen(&mut self) -> Option<Screen>;
    fn shot(&mut self) -> Result<String, String>;
    fn act(&mut self, action: &Act) -> Result<(), String>;
    fn settle(&mut self);
    fn open_scratch(&mut self) -> Result<Option<String>, String> {
        Ok(None)
    }
    fn close_scratch(&mut self, _title_hint: &str) {}
    fn model_probe(&mut self, _list: &str) -> Option<ModelProbe> {
        None
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ScenarioMetrics {
    pub name: String,
    pub passed: bool,
    pub skipped: bool,
    pub skip_reason: Option<String>,
    pub wall_ms: f64,
    pub action_count: usize,
    pub screen_snapshot_count: usize,
    pub shot_count: usize,
    pub screen_latency_ms: f64,
    pub shot_latency_ms: f64,
    pub snapshot_latency_ms: f64,
    pub model_used: bool,
    pub model_calls: u64,
    pub model_failures: u64,
    pub model_total_ms: f64,
    pub model_avg_ms: f64,
    pub screen_change_evidence: Vec<ChangeEvidence>,
    pub notes: Vec<String>,
    pub failures: Vec<String>,
}

impl ScenarioMetrics {
    pub fn status(&self) -> &'static str {
        if self.skipped {
            "SKIP"
        } else if self.passed {
            "PASS"
        } else {
            "FAIL"
        }
    }

    pub fn skipped(name: &str, reason: impl Into<String>) -> Self {
        ScenarioMetrics {
            name: name.to_string(),
            passed: false,
            skipped: true,
            skip_reason: Some(reason.into()),
            wall_ms: 0.0,
            action_count: 0,
            screen_snapshot_count: 0,
            shot_count: 0,
            screen_latency_ms: 0.0,
            shot_latency_ms: 0.0,
            snapshot_latency_ms: 0.0,
            model_used: false,
            model_calls: 0,
            model_failures: 0,
            model_total_ms: 0.0,
            model_avg_ms: 0.0,
            screen_change_evidence: Vec::new(),
            notes: Vec::new(),
            failures: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct ReportSummary {
    pub passed: usize,
    pub failed: usize,
    pub skipped: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RunReport {
    pub schema: String,
    pub mode: String,
    pub host: String,
    pub model_configured: bool,
    pub session: SessionGate,
    pub wall_ms: f64,
    pub summary: ReportSummary,
    pub scenarios: Vec<ScenarioMetrics>,
}

impl RunReport {
    pub fn new(
        mode: Mode,
        host: impl Into<String>,
        model_configured: bool,
        session: SessionGate,
    ) -> Self {
        RunReport {
            schema: "swooplet-real-bench-v1".into(),
            mode: mode.as_str().into(),
            host: host.into(),
            model_configured,
            session,
            wall_ms: 0.0,
            summary: ReportSummary::default(),
            scenarios: Vec::new(),
        }
    }

    pub fn with_scenarios(mut self, scenarios: Vec<ScenarioMetrics>) -> Self {
        self.scenarios = scenarios;
        self
    }

    pub fn finalize(mut self, wall_ms: f64) -> Self {
        let mut summary = ReportSummary::default();
        for scenario in &self.scenarios {
            if scenario.skipped {
                summary.skipped += 1;
            } else if scenario.passed {
                summary.passed += 1;
            } else {
                summary.failed += 1;
            }
        }
        self.summary = summary;
        self.wall_ms = round3(wall_ms);
        self
    }

    pub fn has_failures(&self) -> bool {
        self.summary.failed > 0
    }
}

/// Build a report whose selected scenarios were all skipped (dry-run or gated).
pub fn skipped_report(
    mode: Mode,
    host: &str,
    session: SessionGate,
    model_configured: bool,
    scenarios: &[String],
    reason: &str,
) -> RunReport {
    let list = scenarios
        .iter()
        .map(|name| ScenarioMetrics::skipped(name, reason))
        .collect();
    RunReport::new(mode, host, model_configured, session)
        .with_scenarios(list)
        .finalize(0.0)
}

pub fn run_dry_run(config: &Config, session: SessionGate) -> RunReport {
    skipped_report(
        Mode::DryRun,
        "dry-run",
        session,
        config.model.is_some(),
        &config.scenarios,
        "dry-run: no desktop or model actions performed",
    )
}

pub fn run_mock(config: &Config, session: SessionGate) -> RunReport {
    let started = Instant::now();
    let model_configured = config.model.is_some();
    let scenarios = config
        .scenarios
        .iter()
        .map(|name| {
            let mut host = MockBenchHost::default();
            run_scenario(name, &mut host, model_configured)
        })
        .collect();
    RunReport::new(Mode::Mock, "mock", model_configured, session)
        .with_scenarios(scenarios)
        .finalize(started.elapsed().as_secs_f64() * 1000.0)
}

pub fn render_json(report: &RunReport) -> String {
    serde_json::to_string_pretty(report).unwrap_or_else(|_| "{}".into())
}

fn md_escape(s: &str) -> String {
    s.replace('\n', " ").replace('|', "\\|")
}

pub fn render_markdown(report: &RunReport) -> String {
    let mut out = String::new();
    out.push_str("# Swooplet real-desktop benchmark\n\n");
    out.push_str(&format!("- mode: `{}`\n", report.mode));
    out.push_str(&format!("- host: `{}`\n", report.host));
    out.push_str(&format!(
        "- local model configured: {}\n",
        if report.model_configured { "yes" } else { "no" }
    ));
    out.push_str(&format!(
        "- session: {} ({}) — {}\n",
        if report.session.available { "available" } else { "gated" },
        report.session.kind,
        report.session.reason
    ));
    out.push_str(&format!("- wall: {:.3} ms\n", report.wall_ms));
    out.push_str(&format!(
        "- summary: {} passed, {} failed, {} skipped\n\n",
        report.summary.passed, report.summary.failed, report.summary.skipped
    ));
    out.push_str("| Scenario | Status | Actions | Screens | Shots | Snapshot ms | Model calls | Model avg ms | Evidence |\n");
    out.push_str("| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |\n");
    for scenario in &report.scenarios {
        let evidence = if scenario.screen_change_evidence.is_empty() {
            "-".to_string()
        } else {
            scenario
                .screen_change_evidence
                .iter()
                .map(|e| {
                    format!(
                        "{}: {} ({} px, {:.3}%)",
                        e.label,
                        if e.screen_changed { "changed" } else { "same" },
                        e.changed_pixels,
                        e.changed_fraction * 100.0
                    )
                })
                .collect::<Vec<_>>()
                .join("; ")
        };
        out.push_str(&format!(
            "| `{}` | {} | {} | {} | {} | {:.3} | {} | {:.3} | {} |\n",
            scenario.name,
            scenario.status(),
            scenario.action_count,
            scenario.screen_snapshot_count,
            scenario.shot_count,
            scenario.snapshot_latency_ms,
            scenario.model_calls,
            scenario.model_avg_ms,
            md_escape(&evidence)
        ));
    }
    for scenario in &report.scenarios {
        if let Some(reason) = &scenario.skip_reason {
            out.push_str(&format!(
                "\n- `{}` skipped: {}",
                scenario.name,
                md_escape(reason)
            ));
        }
        for failure in &scenario.failures {
            out.push_str(&format!(
                "\n- `{}` failure: {}",
                scenario.name,
                md_escape(failure)
            ));
        }
        for note in &scenario.notes {
            out.push_str(&format!(
                "\n- `{}` note: {}",
                scenario.name,
                md_escape(note)
            ));
        }
    }
    out.push('\n');
    out
}

pub fn render_report(report: &RunReport, format: OutputFormat) -> String {
    match format {
        OutputFormat::Json => render_json(report),
        OutputFormat::Markdown => render_markdown(report),
    }
}

fn round3(value: f64) -> f64 {
    if value.is_finite() {
        (value * 1000.0).round() / 1000.0
    } else {
        0.0
    }
}

fn elapsed_ms(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1000.0
}

struct ScenarioRun {
    metrics: ScenarioMetrics,
    started: Instant,
}

impl ScenarioRun {
    fn new(name: &str) -> Self {
        ScenarioRun {
            metrics: ScenarioMetrics::skipped(name, ""),
            started: Instant::now(),
        }
    }

    fn begin(mut self) -> Self {
        self.metrics.skipped = false;
        self.metrics.skip_reason = None;
        self.metrics.passed = false;
        self.metrics.failures.clear();
        self
    }

    fn fail(&mut self, message: impl Into<String>) {
        self.metrics.failures.push(message.into());
    }

    fn skip(&mut self, reason: impl Into<String>) {
        self.metrics.skipped = true;
        self.metrics.skip_reason = Some(reason.into());
    }

    fn sync_latency(&mut self) {
        self.metrics.snapshot_latency_ms =
            round3(self.metrics.screen_latency_ms + self.metrics.shot_latency_ms);
    }

    fn read_screen(&mut self, host: &mut dyn BenchHost) -> Option<Screen> {
        let started = Instant::now();
        let screen = host.screen();
        self.metrics.screen_snapshot_count += 1;
        self.metrics.screen_latency_ms = round3(
            self.metrics.screen_latency_ms + elapsed_ms(started),
        );
        self.sync_latency();
        screen
    }

    fn read_shot(&mut self, host: &mut dyn BenchHost) -> Result<String, String> {
        let started = Instant::now();
        let shot = host.shot();
        self.metrics.shot_count += 1;
        self.metrics.shot_latency_ms =
            round3(self.metrics.shot_latency_ms + elapsed_ms(started));
        self.sync_latency();
        shot
    }

    fn observe(&mut self, host: &mut dyn BenchHost) -> Result<(Option<Screen>, String), String> {
        let screen = self.read_screen(host);
        let shot = self.read_shot(host)?;
        Ok((screen, shot))
    }

    fn act(&mut self, host: &mut dyn BenchHost, action: &Act) -> Result<(), String> {
        self.metrics.action_count += 1;
        host.act(action)?;
        host.settle();
        Ok(())
    }

    fn finish(mut self) -> ScenarioMetrics {
        self.sync_latency();
        self.metrics.wall_ms = round3(elapsed_ms(self.started));
        self.metrics.passed = !self.metrics.skipped && self.metrics.failures.is_empty();
        self.metrics
    }
}

fn screen_title_matches(screen: &Screen, hint: &str) -> bool {
    let want = hint.trim().to_lowercase();
    !want.is_empty() && screen.title.to_lowercase().contains(&want)
}

fn screen_has_text(screen: &Screen, text: &str) -> bool {
    screen
        .items
        .iter()
        .any(|item| item.value.contains(text) || item.name.contains(text))
}

fn screen_looks_available(screen: &Screen) -> bool {
    screen.size.0 > 0.0
        && screen.size.1 > 0.0
        && !(screen.app.trim().is_empty()
            && screen.title.trim().is_empty()
            && screen.items.is_empty())
}

fn scenario_snapshot_timing(host: &mut dyn BenchHost) -> ScenarioMetrics {
    let mut r = ScenarioRun::new("snapshot_timing").begin();
    match r.observe(host) {
        Ok((screen, shot)) => {
            match screen {
                Some(screen) if screen_looks_available(&screen) => {
                    let structural = perception::StructuralSummary::from_screen(&screen);
                    r.metrics.notes.push(format!(
                        "screen_items={} menus={} apps={} roles={}",
                        structural.item_count,
                        structural.menu_count,
                        structural.app_count,
                        structural.role_counts.len()
                    ));
                }
                Some(_) => r.fail("accessibility snapshot returned no front window (AT-SPI unavailable?)"),
                None => r.fail("accessibility screen snapshot unavailable"),
            }
            if let Err(e) = perception::fingerprint_base64(&shot) {
                r.fail(format!("screenshot was not a decodable image: {e}"));
            } else {
                r.metrics.notes.push(format!(
                    "screen_shot_bytes={}",
                    shot.len()
                ));
            }
        }
        Err(e) => r.fail(format!("screen snapshot failed: {e}")),
    }
    r.finish()
}

fn scenario_scratch_window_roundtrip(host: &mut dyn BenchHost) -> ScenarioMetrics {
    let mut r = ScenarioRun::new("scratch_window_roundtrip").begin();
    let hint = match host.open_scratch() {
        Ok(Some(hint)) => hint,
        Ok(None) => {
            r.skip("no safe scratch editor available");
            return r.finish();
        }
        Err(e) => {
            r.fail(format!("scratch editor could not be opened: {e}"));
            return r.finish();
        }
    };

    let outcome: Result<(), String> = (|| {
        let (initial_screen, _initial_shot) = r.observe(host)?;
        let initial = initial_screen
            .ok_or_else(|| "accessibility screen is unavailable in the scratch window".to_string())?;
        if !screen_title_matches(&initial, &hint) {
            return Err("scratch window title does not match the temporary document; refusing to type".into());
        }
        let field = initial
            .items
            .iter()
            .find(|item| item.role == "field")
            .cloned()
            .ok_or_else(|| "scratch window has no writable text field".to_string())?;
        let row = Row {
            id: field.id,
            role: field.role,
            name: field.name.clone(),
            value: field.value.clone(),
            same: 0,
        };
        r.act(host, &Act::Click(How::Click, Spot::Row(row)))?;

        let (before_screen, before_shot) = r.observe(host)?;
        let before = before_screen
            .ok_or_else(|| "accessibility screen is unavailable after focusing".to_string())?;
        if !screen_title_matches(&before, &hint) {
            return Err("scratch window lost focus before typing; refusing to type".into());
        }

        let token: &str = "swooplet-bench";
        r.act(host, &Act::Type(token.to_string(), false))?;
        let (type_screen, type_shot) = r.observe(host)?;
        let type_screen = type_screen
            .ok_or_else(|| "accessibility screen is unavailable after typing".to_string())?;
        let evidence = screen_change_evidence("type", &before_shot, &type_shot, &before, &type_screen)?;
        let type_changed = evidence.screen_changed;
        r.metrics.screen_change_evidence.push(evidence);
        if !type_changed {
            return Err("typing produced no observable screen change".into());
        }

        r.act(host, &Act::Key("ctrl+z".into(), 1))?;
        let (undo_screen, undo_shot) = r.observe(host)?;
        let undo_screen = undo_screen
            .ok_or_else(|| "accessibility screen is unavailable after undo".to_string())?;
        let evidence = screen_change_evidence("undo", &type_shot, &undo_shot, &type_screen, &undo_screen)?;
        let undo_changed = evidence.screen_changed;
        r.metrics.screen_change_evidence.push(evidence);
        if !undo_changed {
            return Err("undo produced no observable screen change".into());
        }
        if screen_has_text(&type_screen, token) && screen_has_text(&undo_screen, token) {
            return Err("undo left the typed marker visible in accessibility text".into());
        }

        r.act(host, &Act::Scroll("down".into(), 2))?;
        let (scroll_screen, scroll_shot) = r.observe(host)?;
        let scroll_screen = scroll_screen
            .ok_or_else(|| "accessibility screen is unavailable after scrolling".to_string())?;
        let evidence = screen_change_evidence("scroll", &undo_shot, &scroll_shot, &undo_screen, &scroll_screen)?;
        let scroll_changed = evidence.screen_changed;
        r.metrics.screen_change_evidence.push(evidence);
        if !scroll_changed {
            return Err("scroll produced no observable screen change".into());
        }
        Ok(())
    })();

    if let Err(e) = outcome {
        r.fail(e);
    }
    host.close_scratch(&hint);
    r.finish()
}

fn scenario_permission_interruption_dry_run() -> ScenarioMetrics {
    let mut r = ScenarioRun::new("permission_interruption_dry_run").begin();
    let rows = [
        Row { id: 1, role: "field", name: "Message".into(), value: "draft".into(), same: 0 },
        Row { id: 2, role: "button", name: "Action".into(), value: String::new(), same: 0 },
    ];
    let ctx = GateContext {
        app: "Scratch",
        title: "Scratch",
        edited: false,
        rows: &rows,
        said: "",
        selected_all: false,
        planner: None,
        locale: "en",
    };
    match guard::assess(GateAction::Key("enter"), &ctx) {
        Some(verdict) => {
            if verdict.intent.risk != Risk::Send {
                r.fail(format!(
                    "permission gate returned risk {} instead of send",
                    verdict.intent.risk.name()
                ));
            }
            if !verdict.evidence.contains(&"executor:enter-in-composer") {
                r.fail("permission gate missed the structural filled-composer evidence");
            }
            r.metrics.notes.push(format!(
                "permission_gate_risk={} evidence={}",
                verdict.intent.risk.name(),
                verdict.evidence.len()
            ));
        }
        None => r.fail("permission gate did not request confirmation for a structurally committing action"),
    }

    let mut store = PermissionStore::new();
    let action = GateAction::Click(&rows[0]);
    let remembered = guard::remember_permission(&mut store, &ctx, action, ApprovalScope::Session, 10);
    let allowed_same = guard::has_permission(&store, &ctx, action, 11);
    let other = GateContext {
        app: "Other",
        title: "Other",
        edited: false,
        rows: &rows,
        said: "",
        selected_all: false,
        planner: None,
        locale: "en",
    };
    let allowed_other = guard::has_permission(&store, &other, action, 11);
    if !remembered || !allowed_same {
        r.fail("scoped permission grant was not reusable on the same surface");
    }
    if allowed_other {
        r.fail("scoped permission grant leaked to another surface");
    }

    let mut ledger = ProgressLedger::new();
    ledger.start_task("benchmark scratch task");
    ledger.set_step(1);
    ledger.set_total_steps(2);
    ledger.checkpoint_interruption(
        "waiting for a structural choice",
        &["First".into(), "Second".into()],
        Some("benchmark scratch task"),
    );
    let preserved = ledger.active_checkpoint().is_some_and(|cp| {
        cp.goal == "benchmark scratch task" && cp.options.len() == 2 && !cp.resumed
    });
    if !preserved {
        r.fail("interruption checkpoint was not preserved");
    } else {
        ledger.resume_checkpoint("benchmark scratch task");
        if ledger.active_checkpoint().is_some() {
            r.fail("interruption checkpoint remained active after resume");
        }
        if !ledger.checkpoint().is_some_and(|cp| cp.resumed) {
            r.fail("interruption checkpoint was not marked resumed");
        }
    }
    r.metrics.notes.push("interruption_checkpoint_preserved_and_resumed".into());
    r.finish()
}

fn scenario_local_model_probe(host: &mut dyn BenchHost, model_configured: bool) -> ScenarioMetrics {
    let mut r = ScenarioRun::new("local_model_probe").begin();
    if !model_configured {
        r.skip("no local model endpoint configured");
        return r.finish();
    }
    let Some(screen) = r.read_screen(host) else {
        r.fail("accessibility screen is unavailable for the model prompt");
        return r.finish();
    };
    let list = make_list_for(&screen, "");
    match host.model_probe(&list.text) {
        Some(probe) => {
            r.metrics.model_used = probe.calls > 0 || probe.error.is_some();
            r.metrics.model_calls = probe.calls;
            r.metrics.model_failures = probe.failures;
            r.metrics.model_total_ms = round3(probe.total_ms);
            r.metrics.model_avg_ms = round3(probe.avg_ms);
            if let Some(err) = probe.error {
                r.fail(format!("model probe failed: {err}"));
            }
            if probe.calls == 0 {
                r.fail("model probe made no model calls");
            }
            if probe.failures > 0 {
                r.fail(format!(
                    "model probe recorded {} failed call(s)",
                    probe.failures
                ));
            }
            if probe.valid_actions == 0 && !r.metrics.failures.iter().any(|f| f.starts_with("model probe")) {
                r.fail("model answer did not parse as a known action");
            }
            r.metrics
                .notes
                .push(format!("valid_actions={}", probe.valid_actions));
            if let Some(note) = probe.note {
                r.metrics.notes.push(note);
            }
        }
        None => r.fail("host does not support model probing"),
    }
    r.finish()
}

pub fn run_scenario(
    name: &str,
    host: &mut dyn BenchHost,
    model_configured: bool,
) -> ScenarioMetrics {
    match name {
        "snapshot_timing" => scenario_snapshot_timing(host),
        "scratch_window_roundtrip" => scenario_scratch_window_roundtrip(host),
        "permission_interruption_dry_run" => scenario_permission_interruption_dry_run(),
        "local_model_probe" => scenario_local_model_probe(host, model_configured),
        _ => {
            let mut m = ScenarioMetrics::skipped(name, "");
            m.skipped = false;
            m.skip_reason = None;
            m.failures.push(format!("unknown scenario: {name}"));
            m
        }
    }
}

// ---------- in-memory mock host for --mock and pure tests ----------

pub struct MockBenchHost {
    scratch_open: bool,
    scratch_hint: String,
    text: String,
    version: u32,
    scroll: u32,
    actions: usize,
}

impl Default for MockBenchHost {
    fn default() -> Self {
        MockBenchHost {
            scratch_open: false,
            scratch_hint: "scratch-demo.txt".into(),
            text: String::new(),
            version: 0,
            scroll: 0,
            actions: 0,
        }
    }
}

impl MockBenchHost {
    pub fn action_count(&self) -> usize {
        self.actions
    }

    fn current_screen(&self) -> Screen {
        if self.scratch_open {
            Screen {
                app: "Scratch Editor".into(),
                title: format!("{} - Scratch Editor", self.scratch_hint),
                items: vec![Item {
                    id: 1,
                    role: "field",
                    name: "Document".into(),
                    value: if self.text.is_empty() {
                        "empty".into()
                    } else {
                        self.text.clone()
                    },
                }],
                apps: vec!["Scratch Editor".into()],
                all_apps: vec!["Scratch Editor".into()],
                size: (1280.0, 800.0),
                scale: 1.0,
                ..Default::default()
            }
        } else {
            Screen {
                app: "Mock Desktop".into(),
                title: "Mock Desktop".into(),
                items: vec![Item {
                    id: 1,
                    role: "button",
                    name: "Sample".into(),
                    value: String::new(),
                }],
                apps: vec!["Mock Desktop".into()],
                all_apps: vec!["Mock Desktop".into()],
                size: (1280.0, 800.0),
                scale: 1.0,
                ..Default::default()
            }
        }
    }

    fn mock_png(&self) -> String {
        const COLORS: [[u8; 3]; 8] = [
            [12, 24, 48],
            [220, 64, 48],
            [40, 190, 96],
            [64, 96, 224],
            [228, 196, 44],
            [196, 48, 196],
            [32, 196, 204],
            [240, 240, 240],
        ];
        let index = (self.version as usize + self.scroll as usize * 3) % COLORS.len();
        let image = image::RgbImage::from_pixel(24, 24, image::Rgb(COLORS[index]));
        let mut bytes = Vec::new();
        let _ = image::DynamicImage::ImageRgb8(image).write_to(
            &mut Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        );
        base64(&bytes)
    }
}

impl BenchHost for MockBenchHost {
    fn screen(&mut self) -> Option<Screen> {
        Some(self.current_screen())
    }

    fn shot(&mut self) -> Result<String, String> {
        Ok(self.mock_png())
    }

    fn act(&mut self, action: &Act) -> Result<(), String> {
        self.actions += 1;
        match action {
            Act::Type(text, _) => self.text.push_str(text),
            Act::Key(key, _) if key.eq_ignore_ascii_case("ctrl+z") || key.eq_ignore_ascii_case("cmd+z") => {
                if let Some(pos) = self.text.rfind("swooplet-bench") {
                    self.text.truncate(pos);
                } else {
                    self.text.clear();
                }
            }
            Act::Scroll(_, by) => self.scroll = self.scroll.saturating_add(*by),
            _ => {}
        }
        self.version = self.version.wrapping_add(1);
        Ok(())
    }

    fn settle(&mut self) {}

    fn open_scratch(&mut self) -> Result<Option<String>, String> {
        self.scratch_open = true;
        self.text.clear();
        self.version = self.version.wrapping_add(1);
        Ok(Some(self.scratch_hint.clone()))
    }

    fn close_scratch(&mut self, _title_hint: &str) {
        self.scratch_open = false;
        self.version = self.version.wrapping_add(1);
    }

    fn model_probe(&mut self, _list: &str) -> Option<ModelProbe> {
        Some(ModelProbe {
            calls: 2,
            failures: 0,
            total_ms: 0.0,
            avg_ms: 0.0,
            valid_actions: 1,
            error: None,
            note: Some("synthetic mock model probe (no network)".into()),
        })
    }
}

/// Small JSON summary used in tests and callers that want to inspect a
/// single report object.
pub fn report_json_value(report: &RunReport) -> serde_json::Value {
    json!({
        "mode": report.mode,
        "host": report.host,
        "model_configured": report.model_configured,
        "summary": report.summary,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: std::collections::HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |key| map.get(key).cloned()
    }

    fn empty_env() -> impl Fn(&str) -> Option<String> {
        |_| None
    }

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parse_defaults_to_safe_dry_run_markdown_with_all_scenarios() {
        let command = parse_args(&[], &empty_env()).unwrap();
        match command {
            Command::Run(config) => {
                assert_eq!(config.mode, Mode::DryRun);
                assert_eq!(config.format, OutputFormat::Markdown);
                assert!(config.model.is_none());
                assert!(config.scratch_editor.is_none());
                assert_eq!(
                    config.scenarios,
                    scenario_names()
                        .into_iter()
                        .map(str::to_string)
                        .collect::<Vec<_>>()
                );
            }
            other => panic!("expected Run, got {other:?}"),
        }
    }

    #[test]
    fn parse_options_modes_model_and_scenarios() {
        let config = match parse_args(
            &args(&[
                "--mock",
                "--json",
                "--model-port",
                "8080",
                "--model-key",
                "secret",
                "--scratch-editor",
                "editor",
                "snapshot_timing",
                "local_model_probe",
            ]),
            &empty_env(),
        )
        .unwrap()
        {
            Command::Run(config) => config,
            other => panic!("expected Run, got {other:?}"),
        };
        assert_eq!(config.mode, Mode::Mock);
        assert_eq!(config.format, OutputFormat::Json);
        assert_eq!(
            config.model,
            Some(ModelEndpoint { port: 8080, key: "secret".into() })
        );
        assert_eq!(config.scratch_editor.as_deref(), Some("editor"));
        assert_eq!(config.scenarios, vec!["snapshot_timing", "local_model_probe"]);

        let real = match parse_args(
            &args(&["--real", "--model-port=9090", "--model-key=abc", "--scratch-editor=x"]),
            &empty_env(),
        )
        .unwrap()
        {
            Command::Run(config) => config,
            other => panic!("expected Run, got {other:?}"),
        };
        assert_eq!(real.mode, Mode::Real);
        assert_eq!(
            real.model,
            Some(ModelEndpoint { port: 9090, key: "abc".into() })
        );
        assert_eq!(real.scratch_editor.as_deref(), Some("x"));
    }

    #[test]
    fn parse_uses_env_model_endpoint_and_cli_overrides_it() {
        let env = env_of(&[
            (MODEL_PORT_ENV, "11434"),
            (MODEL_KEY_ENV, "envkey"),
            (SCRATCH_EDITOR_ENV, "env-editor"),
        ]);
        let config = match parse_args(&args(&["--mock"]), &env).unwrap() {
            Command::Run(config) => config,
            other => panic!("expected Run, got {other:?}"),
        };
        assert_eq!(
            config.model,
            Some(ModelEndpoint { port: 11434, key: "envkey".into() })
        );
        assert_eq!(config.scratch_editor.as_deref(), Some("env-editor"));

        let overridden = match parse_args(
            &args(&["--mock", "--model-port", "1234", "--model-key", "cli"]),
            &env,
        )
        .unwrap()
        {
            Command::Run(config) => config,
            other => panic!("expected Run, got {other:?}"),
        };
        assert_eq!(
            overridden.model,
            Some(ModelEndpoint { port: 1234, key: "cli".into() })
        );
    }

    #[test]
    fn parse_rejects_conflicts_and_invalid_values() {
        assert!(parse_args(&args(&["--mock", "--real"]), &empty_env()).is_err());
        assert!(parse_args(&args(&["--json", "--markdown"]), &empty_env()).is_err());
        assert!(parse_args(&args(&["--model-port", "0"]), &empty_env()).is_err());
        assert!(parse_args(&args(&["--model-port", "abc"]), &empty_env()).is_err());
        assert!(parse_args(&args(&["--model-key", "k"]), &empty_env()).is_err());
        assert!(parse_args(&args(&["--unknown"]), &empty_env()).is_err());
        assert!(parse_args(&args(&["does_not_exist"]), &empty_env()).is_err());
        assert!(parse_args(&args(&["--scratch-editor", " "]), &empty_env()).is_err());
        assert!(parse_args(&args(&["--model-port"]), &empty_env()).is_err());
    }

    #[test]
    fn parse_list_and_help() {
        assert_eq!(
            parse_args(&args(&["--list"]), &empty_env()).unwrap(),
            Command::List
        );
        assert_eq!(
            parse_args(&args(&["--help"]), &empty_env()).unwrap(),
            Command::Help
        );
        let usage = usage();
        for name in scenario_names() {
            assert!(usage.contains(name), "usage should list {name}");
        }
    }

    #[test]
    fn session_gate_detects_x11_wayland_and_headless() {
        let headless = check_session(&empty_env());
        assert!(!headless.available);
        assert_eq!(headless.kind, "unknown");

        let x11 = check_session(&env_of(&[
            ("XDG_SESSION_TYPE", "x11"),
            ("DISPLAY", ":99"),
        ]));
        assert!(x11.available);
        assert_eq!(x11.kind, "x11");

        let x11_missing_display = check_session(&env_of(&[("XDG_SESSION_TYPE", "x11")]));
        assert!(!x11_missing_display.available);

        let wayland = check_session(&env_of(&[
            ("XDG_SESSION_TYPE", "wayland"),
            ("WAYLAND_DISPLAY", "wayland-0"),
        ]));
        assert!(wayland.available);
        assert_eq!(wayland.kind, "wayland");

        let wayland_implicit = check_session(&env_of(&[("WAYLAND_DISPLAY", "wayland-0")]));
        assert!(wayland_implicit.available);
        assert_eq!(wayland_implicit.kind, "wayland");

        let wayland_missing_socket = check_session(&env_of(&[("XDG_SESSION_TYPE", "wayland")]));
        assert!(!wayland_missing_socket.available);
        assert_eq!(wayland_missing_socket.kind, "wayland");
    }

    #[test]
    fn screen_change_evidence_detects_pixel_and_structural_changes() {
        let a = Screen {
            app: "Editor".into(),
            title: "Doc".into(),
            items: vec![Item { id: 1, role: "field", name: "Text".into(), value: "a".into() }],
            ..Default::default()
        };
        let mut changed = a.clone();
        changed.items[0].value = "b".into();

        let png_a = seed_png([10, 20, 30]);
        let png_b = seed_png([200, 100, 40]);
        let same = screen_change_evidence("same", &png_a, &png_a, &a, &a).unwrap();
        assert!(!same.screen_changed);
        assert!(!same.pixel_changed);
        assert!(!same.structural_changed);

        let different = screen_change_evidence("type", &png_a, &png_b, &a, &changed).unwrap();
        assert!(different.screen_changed);
        assert!(different.pixel_changed);
        assert!(different.structural_changed);
        assert!(different.changed_pixels > 0);
        assert!(different.changed_fraction > 0.0);
        assert_ne!(different.before_fingerprint, different.after_fingerprint);

        let structural_only = screen_change_evidence("structure", &png_a, &png_a, &a, &changed).unwrap();
        assert!(structural_only.screen_changed);
        assert!(!structural_only.pixel_changed);
        assert!(structural_only.structural_changed);

        assert!(screen_change_evidence("bad", "not-an-image", &png_a, &a, &a).is_err());
    }

    fn seed_png(color: [u8; 3]) -> String {
        let image = image::RgbImage::from_pixel(8, 8, image::Rgb(color));
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgb8(image)
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        base64(&bytes)
    }

    #[test]
    fn mock_run_passes_all_scenarios_and_reports_metrics() {
        let config = Config {
            mode: Mode::Mock,
            format: OutputFormat::Json,
            model: Some(ModelEndpoint { port: 8080, key: String::new() }),
            scratch_editor: None,
            scenarios: scenario_names().into_iter().map(str::to_string).collect(),
        };
        let session = check_session(&env_of(&[
            ("XDG_SESSION_TYPE", "wayland"),
            ("WAYLAND_DISPLAY", "wayland-0"),
        ]));
        let report = run_mock(&config, session);
        assert_eq!(report.mode, "mock");
        assert_eq!(report.host, "mock");
        assert_eq!(report.summary.passed, 4);
        assert_eq!(report.summary.failed, 0);
        assert_eq!(report.summary.skipped, 0);
        assert!(!report.has_failures());

        let snapshot = &report.scenarios[0];
        assert_eq!(snapshot.name, "snapshot_timing");
        assert!(snapshot.passed);
        assert_eq!(snapshot.action_count, 0);
        assert!(snapshot.screen_snapshot_count >= 1);
        assert!(snapshot.shot_count >= 1);
        assert!(snapshot.snapshot_latency_ms >= 0.0);

        let scratch = &report.scenarios[1];
        assert_eq!(scratch.name, "scratch_window_roundtrip");
        assert!(scratch.passed, "failures: {:?}", scratch.failures);
        assert!(scratch.action_count >= 4);
        let labels: Vec<&str> = scratch
            .screen_change_evidence
            .iter()
            .map(|e| e.label.as_str())
            .collect();
        assert_eq!(labels, vec!["type", "undo", "scroll"]);
        assert!(scratch.screen_change_evidence.iter().all(|e| e.screen_changed));

        let permission = &report.scenarios[2];
        assert!(permission.passed, "failures: {:?}", permission.failures);
        assert_eq!(permission.action_count, 0);

        let model = &report.scenarios[3];
        assert!(model.passed, "failures: {:?}", model.failures);
        assert!(model.model_used);
        assert!(model.model_calls > 0);
        assert_eq!(model.model_failures, 0);

        let json = render_json(&report);
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["schema"], "swooplet-real-bench-v1");
        assert_eq!(value["summary"]["passed"], 4);
        assert_eq!(value["scenarios"][1]["screen_change_evidence"][0]["label"], "type");
        assert!(json.contains("\"snapshot_latency_ms\""));
        assert!(json.contains("\"model_calls\""));

        let markdown = render_markdown(&report);
        assert!(markdown.contains("# Swooplet real-desktop benchmark"));
        assert!(markdown.contains("`scratch_window_roundtrip`"));
        assert!(markdown.contains("type: changed"));
        assert!(markdown.contains("4 passed, 0 failed, 0 skipped"));
    }

    #[test]
    fn mock_without_model_skips_model_probe() {
        let config = Config {
            mode: Mode::Mock,
            format: OutputFormat::Markdown,
            model: None,
            scratch_editor: None,
            scenarios: vec!["snapshot_timing".into(), "local_model_probe".into()],
        };
        let report = run_mock(&config, check_session(&empty_env()));
        assert_eq!(report.summary.passed, 1);
        assert_eq!(report.summary.skipped, 1);
        assert_eq!(report.summary.failed, 0);
        let model = &report.scenarios[1];
        assert!(model.skipped);
        assert_eq!(
            model.skip_reason.as_deref(),
            Some("no local model endpoint configured")
        );
        assert!(!model.model_used);
    }

    #[test]
    fn dry_run_skips_without_host_or_model_action() {
        let config = Config {
            mode: Mode::DryRun,
            format: OutputFormat::Json,
            model: None,
            scratch_editor: None,
            scenarios: scenario_names().into_iter().map(str::to_string).collect(),
        };
        let report = run_dry_run(&config, check_session(&empty_env()));
        assert_eq!(report.mode, "dry-run");
        assert_eq!(report.summary.skipped, 4);
        assert_eq!(report.summary.failed, 0);
        assert!(report.scenarios.iter().all(|s| s.skipped && s.action_count == 0));
        let value = report_json_value(&report);
        assert_eq!(value["summary"]["skipped"], 4);
    }

    #[test]
    fn mock_host_counts_actions_and_generates_valid_frames() {
        let mut host = MockBenchHost::default();
        assert!(host.screen().is_some());
        assert!(perception::fingerprint_base64(&host.shot().unwrap()).is_ok());
        host.act(&Act::Type("x".into(), false)).unwrap();
        host.act(&Act::Scroll("down".into(), 2)).unwrap();
        assert_eq!(host.action_count(), 2);
    }
}
