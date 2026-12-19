//! Deterministic offline benchmark/replay harness for the Brain controller.
//!
//!   cargo run -p swooplet-brain --example bench
//!   cargo run -p swooplet-brain --example bench -- --json
//!   cargo run -p swooplet-brain --example bench -- --json --deterministic
//!   cargo run -p swooplet-brain --example bench -- --list
//!   cargo run -p swooplet-brain --example bench -- direct_native_action
//!
//! Every scenario uses the real controller with a mock Host/Tell and an
//! in-process fake llama-server scripted with deterministic responses. No
//! network access or external model is needed.

#[path = "../tests/support/bench_harness.rs"]
mod harness;

use std::process::ExitCode;

fn usage() -> String {
    let names = harness::scenario_names().join(", ");
    format!(
        "usage: bench [--json] [--deterministic] [--list] [scenario ...]\nscenarios: {names}\n\n  --json           print machine-readable JSON\n  --deterministic  normalize wall_ms to 0.0 for byte-for-byte CI output\n  --list           list scenario names\n"
    )
}

fn main() -> ExitCode {
    let mut json_mode = false;
    let mut deterministic = false;
    let mut list = false;
    let mut requested: Vec<String> = Vec::new();
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--json" => json_mode = true,
            "--deterministic" => deterministic = true,
            "--list" => list = true,
            "-h" | "--help" => {
                print!("{}", usage());
                return ExitCode::SUCCESS;
            }
            other if other.starts_with('-') => {
                eprintln!("unknown option: {other}\n{}", usage());
                return ExitCode::from(2);
            }
            other => requested.push(other.to_string()),
        }
    }
    if list {
        for name in harness::scenario_names() {
            println!("{name}");
        }
        return ExitCode::SUCCESS;
    }
    let results = if requested.is_empty() {
        harness::run_all()
    } else {
        let mut selected = Vec::new();
        for name in &requested {
            match harness::run_scenario(name) {
                Some(result) => selected.push(result),
                None => {
                    eprintln!("unknown scenario: {name}\n{}", usage());
                    return ExitCode::from(2);
                }
            }
        }
        selected
    };
    if json_mode {
        println!("{}", harness::render_json(&results, deterministic));
    } else {
        print!("{}", harness::render_table(&results, deterministic));
    }
    if results.iter().all(|r| r.passed) {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}
