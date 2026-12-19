//! Bench for a live decision-model decider with explicit typed questions.
//!
//!   SWOOPLET_DECIDE_PORT=39721 cargo run -p swooplet-brain --example decide_bench
//!   SWOOPLET_DECIDE_PORT=39721 SWOOPLET_DECIDE_KEY=... cargo run -p swooplet-brain --example decide_bench
//!
//! No word list or embedded corpus is used: the bench sends explicit
//! instructions and options to the configured model.

use std::time::Instant;
use swooplet_brain::decide::{LocalDecider, classify};
use swooplet_brain::net::{Model, Stopper};

fn main() {
    let Some(port) = std::env::var("SWOOPLET_DECIDE_PORT")
        .ok()
        .and_then(|p| p.parse::<u16>().ok())
    else {
        println!("Set SWOOPLET_DECIDE_PORT to a running llama-server");
        return;
    };
    let key = std::env::var("SWOOPLET_DECIDE_KEY").unwrap_or_default();
    let d = LocalDecider {
        model: Model::new(port, &key),
        ensemble: std::env::var("SWOOPLET_DECIDE_ENSEMBLE").is_ok(),
    };
    let stop = Stopper::default();
    let criteria = vec![
        ("first".to_string(), "the first option".to_string()),
        ("second".to_string(), "the second option".to_string()),
    ];
    for state in ["state A", "state B"] {
        let t = Instant::now();
        match classify(&d, state, "Choose the matching option.", criteria.clone(), &stop) {
            Ok(a) => println!(
                "{state}: {} confidence {:.2} coverage {:.2} {:.1}ms",
                a.choice,
                a.confidence,
                a.coverage,
                t.elapsed().as_secs_f64() * 1000.0
            ),
            Err(e) => println!("{state}: error {e}"),
        }
    }
}
