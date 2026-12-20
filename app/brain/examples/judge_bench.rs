//! Accuracy and speed of the judge functions in `swooplet_brain::judge`,
//! run through the Julia decider on the labelled cases in `judge_cases.json`.
//!
//!   cargo run -p swooplet-brain --example judge_bench
//!   JULIA_URL=http://127.0.0.1:18002 JULIA_KEY=... cargo run -p swooplet-brain --example judge_bench
//!
//! Prints accuracy on the 'tune' and 'held' splits and the median milliseconds
//! per judgment. Needs a running Julia server; it sends one request at a time.

use serde_json::Value;
use std::time::Instant;
use swooplet_brain::decide::{Decider, JuliaDecider};
use swooplet_brain::judge;
use swooplet_brain::net::Stopper;

fn text<'a>(c: &'a Value, key: &str) -> &'a str {
    c[key].as_str().unwrap_or("")
}

/// Runs one judgment over the cases of one split. Returns (accuracy, median ms, count).
fn bench(
    cases: &[Value],
    split: &str,
    threshold: f64,
    judge_one: &dyn Fn(&Value) -> Result<f64, String>,
) -> (f64, f64, usize) {
    let mut correct = 0usize;
    let mut times = Vec::new();
    let mut n = 0usize;
    for c in cases.iter().filter(|c| c["split"] == split) {
        let t = Instant::now();
        let got = judge_one(c);
        times.push(t.elapsed().as_secs_f64() * 1000.0);
        let label = c["label"].as_bool().unwrap_or(false);
        // An error counts as a wrong answer, so a broken server cannot look good.
        let said = matches!(got, Ok(p) if p >= threshold);
        if said == label {
            correct += 1;
        }
        n += 1;
    }
    times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let median = times.get(times.len() / 2).copied().unwrap_or(0.0);
    let acc = if n == 0 { 0.0 } else { correct as f64 / n as f64 };
    (acc, median, n)
}

fn main() {
    let url = std::env::var("JULIA_URL").unwrap_or_else(|_| "http://127.0.0.1:18002".into());
    let key = std::env::var("JULIA_KEY").unwrap_or_default();
    let mut julia = JuliaDecider::new(&url, &key);
    julia.enabled = true;
    let d: &dyn Decider = &julia;
    let stop = Stopper::default();

    let all: Value = serde_json::from_str(include_str!("judge_cases.json")).expect("judge_cases.json is valid JSON");

    let rows: Vec<(&str, f64, Box<dyn Fn(&Value) -> Result<f64, String> + '_>)> = vec![
        (
            "step_ready",
            judge::READY,
            Box::new(|c: &Value| judge::step_ready(d, text(c, "heard"), text(c, "step"), &stop)),
        ),
        (
            "cancels",
            judge::CANCEL,
            Box::new(|c: &Value| judge::cancels(d, text(c, "doing"), text(c, "recent"), &stop)),
        ),
        (
            "asks_for_action",
            judge::ACTION,
            Box::new(|c: &Value| judge::asks_for_action(d, text(c, "words"), &stop)),
        ),
        (
            "several_steps",
            judge::SEVERAL,
            Box::new(|c: &Value| judge::several_steps(d, text(c, "request"), &stop)),
        ),
        (
            "condition_met",
            judge::MET,
            Box::new(|c: &Value| judge::condition_met(d, text(c, "condition"), text(c, "screen"), &stop)),
        ),
    ];

    println!("{:<16} {:>9} {:>9} {:>6} {:>8} {:>6}", "judgment", "tune", "held", "thr", "ms", "n");
    for (name, threshold, f) in &rows {
        let cases = all[*name].as_array().cloned().unwrap_or_default();
        let (tune, ms_tune, n_tune) = bench(&cases, "tune", *threshold, f.as_ref());
        let (held, ms_held, n_held) = bench(&cases, "held", *threshold, f.as_ref());
        let ms = (ms_tune + ms_held) / 2.0;
        println!(
            "{:<16} {:>8.1}% {:>8.1}% {:>6.2} {:>7.0} {:>3}/{:<3}",
            name,
            tune * 100.0,
            held * 100.0,
            threshold,
            ms,
            n_tune,
            n_held
        );
    }
}
