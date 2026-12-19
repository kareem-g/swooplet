//! Structured JSONL trace for Swooplet's three-lane live runtime.
//!
//! In the spirit of OpenSkydive's per-run `trace.jsonl`, each goal, route
//! decision, gate decision, planner wake/fence, action, frame fingerprint,
//! human takeover and stop is appended as one JSON object with a timestamp.
//! Tracing is opt-in: set `SWOOPLET_TRACE_JSON` to a file path before launch.
use serde_json::{Value, json};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

static OUT: OnceLock<Mutex<Option<File>>> = OnceLock::new();

fn file() -> &'static Mutex<Option<File>> {
    OUT.get_or_init(|| {
        let f = std::env::var_os("SWOOPLET_TRACE_JSON").and_then(|p| {
            let p = PathBuf::from(p);
            if let Some(d) = p.parent() {
                let _ = std::fs::create_dir_all(d);
            }
            OpenOptions::new().create(true).append(true).open(&p).ok().inspect(|_| eprintln!("[trace] writing {}", p.display()))
        });
        Mutex::new(f)
    })
}

/// True when the trace file was configured and opened.
pub fn enabled() -> bool {
    file().lock().is_ok_and(|f| f.is_some())
}

/// Append one event. No-op when tracing is off; never panics the app.
/// Secret-shaped strings and sensitive JSON fields are structurally
/// redacted before the record is written.
pub fn emit(event: &str, data: Value) {
    let Ok(mut guard) = file().lock() else { return };
    let Some(f) = guard.as_mut() else { return };
    let t = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let event = swooplet_brain::policy::redact_text(event);
    let data = swooplet_brain::policy::redact_json(&data);
    let rec = json!({"t": t, "event": event, "data": data});
    let _ = writeln!(f, "{rec}");
    let _ = f.flush();
}
