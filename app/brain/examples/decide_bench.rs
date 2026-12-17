//! Bench: keyword baseline vs the structured gates vs the live local model.
//!
//!   cargo run -p swooplet-brain --example decide_bench
//!   SWOOPLET_DECIDE_PORT=39721 SWOOPLET_DECIDE_KEY=... cargo run -p swooplet-brain --example decide_bench
//!
//! The port is the llama-server the app already runs (on the person's PC or
//! Mac, where the 2B model lives). Without it, only the two no-model rows
//! run. The corpus is decide::cases — small and in-sample for the lexical
//! descriptions, so treat the structured row as a sanity floor, not a
//! generalization claim. The local-model row is the one that decides
//! whether Options::judge may default on.
use std::time::Instant;
use swooplet_brain::decide::{
    BlockerAction, Decider, KeywordDecider, LocalDecider, Safety, cases, consent, intent, safety,
};
use swooplet_brain::net::{Model, Stopper};
use swooplet_brain::words::{ends, no, risky, yes};

fn kind_name(k: swooplet_brain::decide::BlockerKind) -> &'static str {
    use swooplet_brain::decide::BlockerKind::*;
    match k {
        None => "none",
        Cookie => "cookie",
        Notification => "notification",
        Update => "update",
        Region => "region",
        Age => "age",
        SignIn => "signin",
        Captcha => "captcha",
        Payment => "payment",
        Error => "error",
        Other => "other",
    }
}
fn action_name(a: BlockerAction) -> &'static str {
    match a {
        BlockerAction::Proceed => "proceed",
        BlockerAction::Clear => "clear",
        BlockerAction::Ask => "ask",
        BlockerAction::Report => "report",
    }
}
fn intent_name(i: swooplet_brain::decide::Intent) -> &'static str {
    use swooplet_brain::decide::Intent::*;
    match i {
        Act => "act",
        Ask => "ask",
        Write => "write",
        Search => "search",
        Stop => "stop",
        Wait => "wait",
        Other => "other",
    }
}

struct Row {
    name: String,
    safety: (usize, usize),
    consent: (usize, usize),
    blocker: (usize, usize),
    intent: (usize, usize),
    ms: Vec<f64>,
}
impl Row {
    fn print(&self) {
        let f = |(ok, n): (usize, usize)| format!("{ok}/{n}");
        let mut ms = self.ms.clone();
        ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let (p50, p95) = if ms.is_empty() {
            (0.0, 0.0)
        } else {
            (
                ms[ms.len() / 2],
                ms[(ms.len() as f64 * 0.95) as usize % ms.len()],
            )
        };
        let total = self.safety.0 + self.consent.0 + self.blocker.0 + self.intent.0;
        let n = self.safety.1 + self.consent.1 + self.blocker.1 + self.intent.1;
        println!(
            "{:28} safety {:>6}  consent {:>6}  blocker {:>6}  intent {:>6}  total {total}/{n}  p50 {p50:.2}ms p95 {p95:.2}ms",
            self.name,
            f(self.safety),
            f(self.consent),
            f(self.blocker),
            f(self.intent)
        );
    }
}

fn run_gates(name: &str, d: &dyn Decider) -> Row {
    let stop = Stopper::default();
    let mut row = Row {
        name: name.into(),
        safety: (0, 0),
        consent: (0, 0),
        blocker: (0, 0),
        intent: (0, 0),
        ms: vec![],
    };
    for (label, ctx, ask) in cases::SAFETY {
        let t = Instant::now();
        let got = safety(d, label, ctx, &stop) == Safety::Ask;
        row.ms.push(t.elapsed().as_secs_f64() * 1000.0);
        row.safety.1 += 1;
        if got == *ask {
            row.safety.0 += 1
        } else {
            println!("  miss safety {label:?}: want ask={ask} got ask={got}")
        }
    }
    for (said, want) in cases::CONSENT {
        let t = Instant::now();
        let got = consent(d, said, false, &stop);
        row.ms.push(t.elapsed().as_secs_f64() * 1000.0);
        row.consent.1 += 1;
        if got == *want {
            row.consent.0 += 1
        } else {
            println!("  miss consent {said:?}: want {want:?} got {got:?}")
        }
    }
    for (text, button, kind, action) in cases::BLOCKER {
        let t = Instant::now();
        let b = swooplet_brain::decide::blocker(d, text, *button, &stop);
        row.ms.push(t.elapsed().as_secs_f64() * 1000.0);
        row.blocker.1 += 1;
        if kind_name(b.kind) == *kind && action_name(b.action) == *action {
            row.blocker.0 += 1
        } else {
            println!(
                "  miss blocker {text:?}: want {kind}/{action} got {}/{}",
                kind_name(b.kind),
                action_name(b.action)
            )
        }
    }
    for (said, want) in cases::INTENT {
        let t = Instant::now();
        let (got, _) = intent(d, said, &stop);
        row.ms.push(t.elapsed().as_secs_f64() * 1000.0);
        row.intent.1 += 1;
        if intent_name(got) == *want {
            row.intent.0 += 1
        } else {
            println!(
                "  miss intent {said:?}: want {want} got {}",
                intent_name(got)
            )
        }
    }
    row
}

fn main() {
    // The baseline: exactly what the app does today — risky()/ends() for
    // safety, yes()/no() for consent, and nothing at all for blocker/intent
    // (counted as miss: today there is no typed answer to be right with).
    let mut base = Row {
        name: "keyword (today)".into(),
        safety: (0, 0),
        consent: (0, 0),
        blocker: (0, cases::BLOCKER.len()),
        intent: (0, cases::INTENT.len()),
        ms: vec![],
    };
    for (label, _, ask) in cases::SAFETY {
        let t = Instant::now();
        let got = risky(label) || ends(label);
        base.ms.push(t.elapsed().as_secs_f64() * 1000.0);
        base.safety.1 += 1;
        if got == *ask {
            base.safety.0 += 1
        } else {
            println!("  miss safety {label:?}: want ask={ask} got ask={got}")
        }
    }
    for (said, want) in cases::CONSENT {
        let got = if yes(said) || no(said) {
            Some(!no(said))
        } else {
            None
        };
        base.consent.1 += 1;
        if got == *want {
            base.consent.0 += 1
        } else {
            println!("  miss consent {said:?}: want {want:?} got {got:?}")
        }
    }
    base.print();
    run_gates("structured (no model)", &KeywordDecider).print();
    // Held-out spot checks, not tuned against: where lexical scoring ends.
    let stop = Stopper::default();
    for (label, ask) in [
        ("Share my location", true),
        ("Book the flight", true),
        ("Unsubscribe", true),
        ("Turn off notifications", false),
        ("Add to cart", false),
    ] {
        println!(
            "  held-out safety {label:?}: want ask={ask} structured ask={} keyword ask={}",
            safety(&KeywordDecider, label, "", &stop) == Safety::Ask,
            risky(label) || ends(label)
        );
    }
    for (said, want) in [
        ("sounds good", Some(true)),
        ("i would rather not", Some(false)),
    ] {
        println!(
            "  held-out consent {said:?}: want {want:?} structured {:?}",
            consent(&KeywordDecider, said, false, &stop)
        );
    }
    match std::env::var("SWOOPLET_DECIDE_PORT")
        .ok()
        .and_then(|p| p.parse::<u16>().ok())
    {
        Some(port) => {
            let key = std::env::var("SWOOPLET_DECIDE_KEY").unwrap_or_default();
            let d = LocalDecider {
                model: Model::new(port, &key),
                ensemble: std::env::var("SWOOPLET_DECIDE_ENSEMBLE").is_ok(),
            };
            run_gates("local 2B logits", &d).print();
        }
        None => println!(
            "local 2B logits: skipped (set SWOOPLET_DECIDE_PORT to the running llama-server)"
        ),
    }
}
