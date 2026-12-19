//! Opt-in real-desktop benchmark runner for the Linux host.
//!
//! Safe modes (no desktop or model needed):
//!   cargo run -p swooplet-linux --example real_bench -- --dry-run --json
//!   cargo run -p swooplet-linux --example real_bench -- --mock --json
//!
//! Opt-in real run on a Linux X11/Wayland desktop:
//!   cargo run -p swooplet-linux --example real_bench -- --real --json
//!   cargo run -p swooplet-linux --example real_bench -- --real --model-port 8080 --model-key ...
//!
//! Real runs only use a temporary scratch document and a safe text editor if
//! one is installed, never save, send, purchase or read user documents, and
//! gate GUI execution on an X11/Wayland session from the environment.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use swooplet_brain::mind::{Ask, Mind};
use swooplet_brain::net::{Model, Stopper};
use swooplet_brain::real_bench::{
    self, BenchHost, Command as BenchCommand, Mode, ModelEndpoint, ModelProbe, OutputFormat,
    RunReport, check_session, parse_args, render_report,
};
use swooplet_brain::run::Act;
use swooplet_brain::words::{Screen, Step};

const DEFAULT_SCRATCH_EDITORS: [&str; 7] = [
    "gnome-text-editor",
    "gedit",
    "mousepad",
    "pluma",
    "leafpad",
    "kate",
    "featherpad",
];

struct ScratchState {
    child: Option<Child>,
    dir: PathBuf,
    title_hint: String,
}

struct RealHost {
    linux: swooplet_linux::Linux,
    scratch: Option<ScratchState>,
    model: Option<ModelEndpoint>,
    scratch_editor: Option<String>,
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    meta.is_file() && meta.permissions().mode() & 0o111 != 0
}

fn find_program(program: &str) -> Option<PathBuf> {
    if program.contains('/') {
        let path = PathBuf::from(program);
        return is_executable(&path).then_some(path);
    }
    let path_var = std::env::var_os("PATH")?;
    std::env::split_paths(&path_var)
        .map(|dir| dir.join(program))
        .find(|candidate| is_executable(candidate))
}

fn find_scratch_editor(preferred: Option<&str>) -> Result<Option<PathBuf>, String> {
    if let Some(name) = preferred {
        return find_program(name)
            .map(Some)
            .ok_or_else(|| format!("configured scratch editor was not found on PATH: {name}"));
    }
    Ok(DEFAULT_SCRATCH_EDITORS
        .iter()
        .find_map(|program| find_program(program)))
}

fn title_matches(screen: &Screen, hint: &str) -> bool {
    let want = hint.trim().to_lowercase();
    !want.is_empty() && screen.title.to_lowercase().contains(&want)
}

fn scratch_dir() -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "swooplet-real-bench-{}-{stamp}",
        std::process::id()
    ))
}

impl RealHost {
    fn new(linux: swooplet_linux::Linux, model: Option<ModelEndpoint>, scratch_editor: Option<String>) -> Self {
        RealHost {
            linux,
            scratch: None,
            model,
            scratch_editor,
        }
    }
}

impl BenchHost for RealHost {
    fn screen(&mut self) -> Option<Screen> {
        self.linux.screen()
    }

    fn shot(&mut self) -> Result<String, String> {
        self.linux.shot(None, 1280, 800, &[])
    }

    fn act(&mut self, action: &Act) -> Result<(), String> {
        self.linux.act(action)
    }

    fn settle(&mut self) {
        self.linux.settle(&|| true);
    }

    fn open_scratch(&mut self) -> Result<Option<String>, String> {
        if self.scratch.is_some() {
            return Err("a scratch editor is already open".into());
        }
        let Some(program) = find_scratch_editor(self.scratch_editor.as_deref())? else {
            return Ok(None);
        };

        let dir = scratch_dir();
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("could not create temporary scratch directory: {e}"))?;
        let stem = format!(
            "swooplet-bench-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let file = dir.join(format!("{stem}.txt"));
        let mut content = String::new();
        for n in 1..=120 {
            content.push_str(&format!("line {n:03}\n"));
        }
        if let Err(e) = std::fs::write(&file, content) {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(format!("could not write temporary scratch document: {e}"));
        }

        let mut child = match Command::new(&program)
            .arg(&file)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(child) => child,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(format!(
                    "could not start scratch editor {}: {e}",
                    program.display()
                ));
            }
        };

        let started = Instant::now();
        let mut appeared = false;
        while started.elapsed() < Duration::from_secs(12) {
            std::thread::sleep(Duration::from_millis(250));
            if let Some(screen) = self.linux.screen() {
                if title_matches(&screen, &stem) {
                    appeared = true;
                    break;
                }
            }
        }
        if !appeared {
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_dir_all(&dir);
            return Err(format!(
                "scratch editor {} did not show the temporary document title in time",
                program.display()
            ));
        }
        self.linux.settle(&|| true);
        self.scratch = Some(ScratchState {
            child: Some(child),
            dir,
            title_hint: stem.clone(),
        });
        Ok(Some(stem))
    }

    fn close_scratch(&mut self, title_hint: &str) {
        let Some(mut state) = self.scratch.take() else {
            return;
        };
        if let Some(mut child) = state.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        std::thread::sleep(Duration::from_millis(150));
        let hint = if title_hint.trim().is_empty() {
            state.title_hint.as_str()
        } else {
            title_hint
        };
        if let Some(screen) = self.linux.screen() {
            if title_matches(&screen, hint) {
                let _ = self.linux.act(&Act::Window("close".into()));
                self.linux.settle(&|| true);
            }
        }
        let _ = std::fs::remove_dir_all(&state.dir);
    }

    fn model_probe(&mut self, list: &str) -> Option<ModelProbe> {
        let endpoint = self.model.clone()?;
        let mut model = Model::new(endpoint.port, &endpoint.key);
        let before = model.metrics();
        let ready = model.ready();
        let mut valid_actions = 0usize;
        let mut error: Option<String> = None;
        if !ready {
            error = Some("local model endpoint did not answer the readiness check".into());
        } else {
            let mind = Mind::Local(model.clone());
            let stop = Stopper::default();
            let ask = Ask {
                words: "choose one safe next action for the current screen",
                sound: None,
            };
            match mind.act(list, &ask, &stop) {
                Ok(answer) => {
                    let steps = swooplet_brain::words::parse(&answer);
                    valid_actions = steps
                        .iter()
                        .filter(|step| !matches!(step, Step::Unknown(_)))
                        .count();
                    if steps.is_empty() {
                        error = Some("local model returned no action lines".into());
                    }
                }
                Err(e) => error = Some(format!("local model action request failed: {e}")),
            }
        }
        let after = model.metrics();
        let calls = after.calls.saturating_sub(before.calls);
        let failures = after.failures.saturating_sub(before.failures);
        let total_us = after.total_us.saturating_sub(before.total_us);
        let total_ms = total_us as f64 / 1000.0;
        let avg_ms = if calls > 0 {
            total_us as f64 / calls as f64 / 1000.0
        } else {
            0.0
        };
        Some(ModelProbe {
            calls,
            failures,
            total_ms,
            avg_ms,
            valid_actions,
            error,
            note: None,
        })
    }
}

fn env_lookup(key: &str) -> Option<String> {
    std::env::var(key).ok()
}

fn print_report(report: &RunReport, format: OutputFormat) {
    println!("{}", render_report(report, format));
}

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = match parse_args(&args, &env_lookup) {
        Ok(command) => command,
        Err(e) => {
            eprintln!("{e}");
            return std::process::ExitCode::from(2);
        }
    };
    let config = match command {
        BenchCommand::Help => {
            print!("{}", real_bench::usage());
            return std::process::ExitCode::SUCCESS;
        }
        BenchCommand::List => {
            for name in real_bench::scenario_names() {
                println!("{name}");
            }
            return std::process::ExitCode::SUCCESS;
        }
        BenchCommand::Run(config) => config,
    };

    let session = check_session(&env_lookup);
    match config.mode {
        Mode::DryRun => {
            let report = real_bench::run_dry_run(&config, session);
            print_report(&report, config.format);
            return std::process::ExitCode::SUCCESS;
        }
        Mode::Mock => {
            let report = real_bench::run_mock(&config, session);
            print_report(&report, config.format);
            return if report.has_failures() {
                std::process::ExitCode::from(1)
            } else {
                std::process::ExitCode::SUCCESS
            };
        }
        Mode::Real => {}
    }

    if !session.available {
        let report = real_bench::skipped_report(
            Mode::Real,
            "linux",
            session.clone(),
            config.model.is_some(),
            &config.scenarios,
            &format!("real desktop gated: {}", session.reason),
        );
        eprintln!("real desktop benchmark gated: {}", session.reason);
        print_report(&report, config.format);
        return std::process::ExitCode::SUCCESS;
    }

    let started = Instant::now();
    let work = scratch_dir();
    if let Err(e) = std::fs::create_dir_all(&work) {
        eprintln!("could not create benchmark config directory: {e}");
        return std::process::ExitCode::from(2);
    }
    let linux = swooplet_linux::Linux::new(work.clone(), Box::new(|_| {}));
    let mut host = RealHost::new(linux, config.model.clone(), config.scratch_editor.clone());
    let scenarios = config
        .scenarios
        .iter()
        .map(|name| real_bench::run_scenario(name, &mut host, config.model.is_some()))
        .collect();
    let report = RunReport::new(
        Mode::Real,
        "linux",
        config.model.is_some(),
        session,
    )
    .with_scenarios(scenarios)
    .finalize(started.elapsed().as_secs_f64() * 1000.0);
    let _ = std::fs::remove_dir_all(&work);
    print_report(&report, config.format);
    if report.has_failures() {
        std::process::ExitCode::from(1)
    } else {
        std::process::ExitCode::SUCCESS
    }
}
