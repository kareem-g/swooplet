//! Local open-source decision models downloaded and run on this computer.
//! No cloud inference: model files live in Swooplet's data folder, a small
//! local Python server (started by Swooplet on 127.0.0.1) runs them with the
//! open-source Julia 1 / `laya` / NanoJev code, and the classifier talks only to it.
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

const LAYA_URL: &str = "https://huggingface.co/convaiinnovations/laya/resolve/main/";
const NANO_URL: &str = "https://huggingface.co/C-Tianyu/NanoJev/resolve/unified-games-v1/";
const JULIA_URL: &str = "https://huggingface.co/SupersonicLabs/Julia-1/resolve/main/";
const LAYA_MODEL_BYTES: u64 = 842_610_000;
const NANO_MODEL_BYTES: u64 = 2_385_000_000;
const JULIA_MODEL_BYTES: u64 = 577_189_056;
const LAYA_PORT: u16 = 18000;
const NANO_PORT: u16 = 18001;
const JULIA_PORT: u16 = 18002;
const KINDS: [&str; 3] = ["julia", "laya", "nanojev"];

#[derive(Default, Clone)]
struct Progress {
    running: bool,
    progress: f64,
    message: String,
}

static PROGRESS: OnceLock<Mutex<HashMap<String, Progress>>> = OnceLock::new();
static RUNNING: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
static CHILDREN: OnceLock<Mutex<HashMap<String, Child>>> = OnceLock::new();

fn progress() -> &'static Mutex<HashMap<String, Progress>> {
    PROGRESS.get_or_init(|| Mutex::new(HashMap::new()))
}
fn running() -> &'static Mutex<HashSet<String>> {
    RUNNING.get_or_init(|| Mutex::new(HashSet::new()))
}
fn children() -> &'static Mutex<HashMap<String, Child>> {
    CHILDREN.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Where downloaded classifiers and their local runtime live.
pub fn root(app: &AppHandle) -> PathBuf {
    app.path().app_data_dir().unwrap_or_default().join("classifiers")
}
fn model_dir(app: &AppHandle, kind: &str) -> PathBuf {
    root(app).join(kind)
}
fn venv_dir(app: &AppHandle) -> PathBuf {
    root(app).join("venv")
}
fn venv_python(app: &AppHandle) -> PathBuf {
    let v = venv_dir(app);
    if cfg!(target_os = "windows") {
        v.join("Scripts").join("python.exe")
    } else {
        v.join("bin").join("python")
    }
}

fn laya_files() -> Vec<(&'static str, u64)> {
    vec![
        ("rl_agent_config.json", 0),
        ("tokenizer/tokenizer.json", 3_600_000),
        ("tokenizer/tokenizer_config.json", 0),
        ("encoder/config.json", 0),
        ("model.safetensors", LAYA_MODEL_BYTES),
    ]
}
fn nano_files() -> Vec<(&'static str, u64)> {
    vec![
        ("config.json", 0),
        ("backbone_config/config.json", 0),
        ("tokenizer/tokenizer.json", 11_400_000),
        ("tokenizer/tokenizer_config.json", 0),
        ("tokenizer/chat_template.jinja", 0),
        ("best.safetensors", NANO_MODEL_BYTES),
    ]
}
fn julia_files() -> Vec<(&'static str, u64)> {
    vec![
        ("config.json", 0),
        ("julia_config.json", 0),
        ("encoder/config.json", 0),
        ("inference-policy.json", 0),
        ("tokenizer/tokenizer.json", 34_363_188),
        ("tokenizer/tokenizer_config.json", 0),
        ("model.safetensors", JULIA_MODEL_BYTES),
        ("pyproject.toml", 0),
        ("julia/__init__.py", 0),
        ("julia/cuda.py", 0),
        ("julia/data.py", 0),
        ("julia/inference.py", 0),
        ("julia/model.py", 0),
        ("julia/probabilities.py", 0),
        ("julia/typed.py", 0),
        ("julia/router/__init__.py", 0),
        ("julia/router/build.py", 0),
        ("julia/router/encoder.py", 0),
        ("julia/router/engine.py", 0),
        ("julia/router/native.py", 0),
        ("julia/router/router.py", 0),
        ("julia/router/specialize.py", 0),
        ("julia/router/transformer.py", 0),
    ]
}

fn files_of(kind: &str) -> Vec<(&'static str, u64)> {
    match kind {
        "julia" => julia_files(),
        "laya" => laya_files(),
        "nanojev" => nano_files(),
        _ => vec![],
    }
}
fn base_url(kind: &str) -> &'static str {
    match kind {
        "julia" => JULIA_URL,
        "laya" => LAYA_URL,
        _ => NANO_URL,
    }
}
fn default_url(kind: &str) -> String {
    format!("http://127.0.0.1:{}", match kind {
        "julia" => JULIA_PORT,
        "laya" => LAYA_PORT,
        _ => NANO_PORT,
    })
}
fn default_size(kind: &str) -> &'static str {
    match kind {
        "julia" => "588 MB",
        "laya" => "843 MB",
        _ => "2.4 GB",
    }
}
fn display_name(kind: &str) -> &'static str {
    match kind {
        "julia" => "Julia 1",
        "laya" => "Laya",
        "nanojev" => "NanoJev",
        _ => "Local model",
    }
}
fn known(kind: &str) -> bool {
    KINDS.contains(&kind)
}

fn model_present(dir: &Path, kind: &str) -> bool {
    let (key, min) = match kind {
        "julia" => ("model.safetensors", 570_000_000),
        "laya" => ("model.safetensors", 800_000_000),
        _ => ("best.safetensors", 2_200_000_000),
    };
    let p = dir.join(key);
    std::fs::metadata(p).map(|m| m.len() >= min).unwrap_or(false)
}

pub fn status(app: &AppHandle, kind: &str) -> Value {
    if !known(kind) {
        return json!({"error": "unknown local model"});
    }
    let dir = model_dir(app, kind);
    let installed = model_present(&dir, kind);
    let runtime_ready = venv_python(app).exists() && root(app).join("runtime.ok").exists();
    let pg = progress().lock().unwrap().get(kind).cloned().unwrap_or_default();
    let running_srv = {
        // try_wait checks without blocking; a finished server is not running.
        // Hold the lock once (locking it again inside the closure deadlocks).
        let mut map = children().lock().unwrap();
        if let Some(child) = map.get_mut(kind) {
            match child.try_wait() {
                Ok(None) => true,
                _ => { map.remove(kind); false }
            }
        } else { false }
    };
    json!({
        "kind": kind,
        "installed": installed,
        "progress": if pg.running { pg.progress } else if installed { 1.0 } else { 0.0 },
        "path": dir.display().to_string(),
        "runtime_ready": runtime_ready,
        "message": pg.message,
        "size_mb": match kind { "julia" => 588, "laya" => 843, _ => 2400 },
        "url": default_url(kind),
        "running": running_srv,
        "server_msg": if runtime_ready { "" } else { "Local Python runtime is prepared during Download" },
    })
}

pub fn all_status(app: &AppHandle) -> Value {
    json!({"julia": status(app, "julia"), "laya": status(app, "laya"), "nanojev": status(app, "nanojev")})
}

fn set_progress(app: &AppHandle, kind: &str, p: Option<(bool, f64, String)>) {
    let mut map = progress().lock().unwrap();
    if let Some((run, val, msg)) = p {
        map.insert(kind.into(), Progress { running: run, progress: val, message: msg });
    } else {
        map.remove(kind);
    }
    drop(map);
    let st = status(app, kind);
    let _ = app.emit_to("settings", "local_model", json!({"kind": kind, "state": st}));
}

fn emit_progress(app: &AppHandle, kind: &str, val: f64, msg: impl Into<String>) {
    set_progress(app, kind, Some((true, val.clamp(0.0, 1.0), msg.into())));
}

/// Start downloading model files in the background (one downloader per kind).
pub fn start_download(app: &AppHandle, kind: &str) -> Result<Value, String> {
    if !known(kind) {
        return Err("Unknown local model".into());
    }
    {
        let mut r = running().lock().unwrap();
        if !r.insert(kind.to_string()) {
            return Ok(status(app, kind));
        }
    }
    let app_bg = app.clone();
    let kind_bg = kind.to_string();
    set_progress(&app_bg, &kind_bg, Some((true, 0.0, "Starting local download…".into())));
    let initial = status(&app_bg, &kind_bg);
    std::thread::spawn(move || {
        let result = download_and_setup(&app_bg, &kind_bg);
        {
            let mut r = running().lock().unwrap();
            r.remove(&kind_bg);
        }
        match result {
            Ok(()) => {
                let mut map = progress().lock().unwrap();
                map.remove(&kind_bg);
                drop(map);
                let st = status(&app_bg, &kind_bg);
                let _ = app_bg.emit_to("settings", "local_model", json!({"kind": kind_bg, "state": st}));
                let _ = app_bg.emit_to("settings", "changed", ());
            }
            Err(e) => {
                set_progress(&app_bg, &kind_bg, Some((false, 0.0, format!("Download failed: {e}"))));
                let _ = app_bg.emit_to("settings", "changed", ());
            }
        }
    });
    Ok(initial)
}

fn download_and_setup(app: &AppHandle, kind: &str) -> Result<(), String> {
    let root = root(app);
    let dir = model_dir(app, kind);
    std::fs::create_dir_all(&dir).map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
    let files = files_of(kind);
    let base = base_url(kind);
    let total: u64 = files.iter().map(|(_, s)| if *s == 0 { 1_000_000 } else { *s }).sum();
    let mut done = 0u64;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_global(Some(Duration::from_secs(60 * 60)))
        .http_status_as_error(false)
        .build()
        .into();
    for (rel, expect) in &files {
        let dest = dir.join(rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let expected = if *expect == 0 { 0 } else { *expect };
        if dest.exists() && expected > 0 && std::fs::metadata(&dest).map(|m| m.len()).unwrap_or(0) >= expected * 95 / 100 {
            done += expected;
            emit_progress(app, kind, 0.80 * (done as f64 / total.max(1) as f64), format!("Already downloaded {rel}"));
            continue;
        }
        if dest.exists() && expected == 0 && std::fs::metadata(&dest).map(|m| m.len()).unwrap_or(0) > 0 {
            done += 1_000_000;
            continue;
        }
        let part = dest.with_extension(format!("{}.part", dest.extension().and_then(|s| s.to_str()).unwrap_or("bin")));
        let mut start = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        let url = format!("{base}{rel}");
        let mut req = agent.get(&url);
        if start > 0 {
            req = req.header("Range", format!("bytes={start}-"));
        }
        let mut resp = req.call().map_err(|e| format!("Could not reach model server ({e})"))?;
        let status = resp.status().as_u16();
        if status != 200 && status != 206 {
            return Err(format!("Model server answered {status} for {rel}"));
        }
        if status == 200 {
            start = 0;
        }
        let mut file = if start > 0 {
            std::fs::OpenOptions::new().append(true).open(&part).map_err(|e| e.to_string())?
        } else {
            std::fs::File::create(&part).map_err(|e| e.to_string())?
        };
        let mut reader = resp.body_mut().as_reader();
        let mut buf = [0u8; 128 * 1024];
        let mut got = start;
        let mut last = Instant::now();
        loop {
            let n = reader.read(&mut buf).map_err(|e| format!("Download interrupted: {e}"))?;
            if n == 0 { break; }
            file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
            got += n as u64;
            if last.elapsed() >= Duration::from_millis(350) {
                let p = 0.78 * ((done + got) as f64 / total.max(1) as f64);
                emit_progress(app, kind, p, format!("Downloading {rel} ({:.0} MB)", got as f64 / 1e6));
                last = Instant::now();
            }
        }
        file.flush().ok();
        drop(file);
        std::fs::rename(&part, &dest).map_err(|e| e.to_string())?;
        done += if expected > 0 { expected } else { got.max(1_000_000) };
        emit_progress(app, kind, (0.80 * (done as f64 / total.max(1) as f64)).min(0.80), format!("Downloaded {rel}"));
    }
    if !model_present(&dir, kind) {
        return Err("Model file is missing after download".into());
    }
    emit_progress(app, kind, 0.82, "Preparing local Python runtime…");
    ensure_runtime(app, kind)?;
    write_server_script(app, kind)?;
    emit_progress(app, kind, 1.0, "Downloaded locally");
    Ok(())
}

fn python_ok(path: &str, args: &[&str]) -> bool {
    let mut cmd = Command::new(path);
    cmd.args(args);
    cmd.stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
}

fn find_python() -> Result<String, String> {
    // GUI apps on macOS often start with a minimal PATH; check the usual
    // Homebrew (Apple silicon and Intel) and local Python locations explicitly
    // on every platform so local models/voice work there too. Prefer the
    // current stable 3.12/3.13 Pythons over whatever `python3` happens to be
    // on PATH (Xcode's 3.9 or a bleeding-edge release without wheels).
    let candidates = [
        "/opt/homebrew/bin/python3.12",
        "/usr/local/bin/python3.12",
        "/opt/homebrew/bin/python3.13",
        "/usr/local/bin/python3.13",
        "python3.12",
        "python3.13",
        "/opt/homebrew/bin/python3",
        "/usr/local/bin/python3",
        "/usr/bin/python3",
        "python3",
        "python",
        "py",
    ];
    for c in candidates {
        // `py` (Windows launcher) needs -3 before -c. Spacy/thinc and Laya
        // need Python 3.10+.
        let mut cmd = Command::new(c);
        if c == "py" { cmd.arg("-3"); }
        let ok = cmd
            .args(["-c", "import sys; raise SystemExit(0 if sys.version_info >= (3, 10) else 1)"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if ok {
            return Ok(c.into());
        }
    }
    Err("Python 3.10+ is required to run local open models, but was not found. Install it from python.org or Homebrew".into())
}

fn venv_python_ok(py: &Path) -> bool {
    let Some(s) = py.to_str() else { return false };
    python_ok(s, &["-c", "import sys; raise SystemExit(0 if sys.version_info >= (3, 10) else 1)"])
}

fn run_logged(cmd: &mut Command, log: &Path) -> Result<(), String> {
    if let Some(parent) = log.parent() { let _ = std::fs::create_dir_all(parent); }
    let out = std::fs::OpenOptions::new().create(true).append(true).open(log).map_err(|e| e.to_string())?;
    let err = out.try_clone().map_err(|e| e.to_string())?;
    let status = cmd.stdout(Stdio::from(out)).stderr(Stdio::from(err)).status().map_err(|e| e.to_string())?;
    if status.success() { Ok(()) } else { Err(format!("runtime setup command failed ({status}); see {}", log.display())) }
}

fn imports_ok(py: &Path, code: &str) -> bool {
    Command::new(py).args(["-c", code]).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
}

fn ensure_runtime(app: &AppHandle, kind: &str) -> Result<(), String> {
    let root = root(app);
    let venv = venv_dir(app);
    let py = venv_python(app);
    let log = root.join("runtime.log");
    if let Some(parent) = py.parent() { std::fs::create_dir_all(parent).map_err(|e| e.to_string())?; }
    if py.exists() && !venv_python_ok(&py) {
        // An older app version may have created the shared venv with a
        // system Python that is too old for Kokoro/spacy or current Laya.
        // Rebuild it with a supported interpreter instead of reusing it.
        let _ = std::fs::remove_dir_all(&venv);
    }
    if !py.exists() {
        let sys = find_python()?;
        emit_progress(app, kind, 0.83, "Creating local Python environment…");
        let mut c = Command::new(&sys);
        if sys == "py" { c.arg("-3"); }
        c.args(["-m", "venv"]).arg(&venv);
        run_logged(&mut c, &log)?;
    }
    // Laya and NanoJev share one local venv: PyTorch + Transformers + safetensors.
    let base = "import torch, transformers, safetensors, numpy; print('ok')";
    if !imports_ok(&py, base) {
        emit_progress(app, kind, 0.84, "Preparing pip in the local Python environment…");
        let mut c = Command::new(&py);
        c.args(["-m", "pip", "install", "--upgrade", "pip", "wheel", "setuptools", "-q"]);
        run_logged(&mut c, &log)?;
        emit_progress(app, kind, 0.86, "Installing PyTorch locally (no cloud inference)…");
        let mut t = Command::new(&py);
        t.args(["-m", "pip", "install", "-q"]);
        if cfg!(target_os = "linux") {
            t.args(["torch", "--index-url", "https://download.pytorch.org/whl/cpu"]);
        } else {
            t.args(["torch"]);
        }
        run_logged(&mut t, &log)?;
        emit_progress(app, kind, 0.90, "Installing Transformers and safetensors locally…");
        let mut h = Command::new(&py);
        h.args(["-m", "pip", "install", "-q", "transformers", "safetensors", "numpy"]);
        run_logged(&mut h, &log)?;
    }
    if kind == "laya" && !imports_ok(&py, "import laya; print('ok')") {
        emit_progress(app, kind, 0.94, "Installing Laya locally…");
        let mut l = Command::new(&py);
        l.args(["-m", "pip", "install", "-q", "laya"]);
        run_logged(&mut l, &log)?;
    }
    if kind == "kokoro" && !imports_ok(&py, "import kokoro, soundfile; print('ok')") {
        emit_progress(app, kind, 0.94, "Installing Kokoro voice locally…");
        let mut k = Command::new(&py);
        k.args(["-m", "pip", "install", "-q", "kokoro", "soundfile"]);
        run_logged(&mut k, &log)?;
    }
    let check = if kind == "laya" { "import torch, transformers, safetensors, laya; print('ok')" }
        else if kind == "kokoro" { "import torch, transformers, safetensors, kokoro, soundfile; print('ok')" }
        else { base };
    if !imports_ok(&py, check) {
        return Err("Local Python runtime could not import the needed packages; see runtime.log".into());
    }
    std::fs::write(root.join("runtime.ok"), "ok").map_err(|e| e.to_string())?;
    Ok(())
}

/// Prepare the local Python runtime that runs Kokoro TTS (bf_emma).
pub fn ensure_kokoro(app: &AppHandle) -> Result<PathBuf, String> {
    ensure_runtime(app, "kokoro")?;
    Ok(venv_python(app))
}

fn laya_server_script() -> &'static str {
    r#"#!/usr/bin/env python3
"""Minimal local Laya server for Swooplet (127.0.0.1 only, no cloud)."""
import json, os, sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

model_dir = sys.argv[1]
port = int(sys.argv[2]) if len(sys.argv) > 2 else 18000
from laya import Agent
agent = Agent(model_dir, device=os.environ.get("SWOOPLET_LAYA_DEVICE", "cpu"))

class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def send_json(self, code, data):
        raw = json.dumps(data, ensure_ascii=False, allow_nan=False).encode("utf-8")
        self.send_response(code)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(raw)))
        self.send_header("Connection", "close")
        self.end_headers()
        try: self.wfile.write(raw)
        except Exception: pass
    def do_GET(self):
        if self.path.split("?", 1)[0] == "/health":
            self.send_json(200, {"ready": True, "local": True, "model": "laya"})
        else:
            self.send_json(404, {"error": "not found"})
    def do_POST(self):
        if self.path.split("?", 1)[0] != "/v1/systemone":
            self.send_json(404, {"error": "not found"}); return
        try:
            n = int(self.headers.get("Content-Length", "0") or 0)
            body = json.loads(self.rfile.read(n) or b"{}")
            state = body.get("state", "")
            questions = body.get("questions") or {}
            if not isinstance(questions, dict) or not questions:
                raise ValueError("questions must be an object")
            out = agent.predict(state, questions)
            if not isinstance(out, dict) or "answers" not in out:
                raise ValueError("model returned unexpected output")
            self.send_json(200, out)
        except Exception as exc:
            self.send_json(400, {"error": str(exc)[:400]})
    def log_message(self, fmt, *args):
        pass

if __name__ == "__main__":
    ThreadingHTTPServer(("127.0.0.1", port), Handler).serve_forever()
"#
}

fn julia_server_script() -> &'static str {
    r#"#!/usr/bin/env python3
"""Minimal local Julia 1 decision server for Swooplet (127.0.0.1 only, no cloud)."""
import json, os, sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

model_dir = sys.argv[1]
port = int(sys.argv[2]) if len(sys.argv) > 2 else 18002
sys.path.insert(0, model_dir)
os.environ.setdefault("HF_HUB_OFFLINE", "1")
os.environ.setdefault("TRANSFORMERS_OFFLINE", "1")
os.environ.setdefault("HF_HUB_DISABLE_TELEMETRY", "1")
os.environ.setdefault("JULIA_CPU_THREADS", "4")

# Julia's optional specialized ModernBERT forward reaches into private
# Transformers internals. The ordinary forward produces the same logits and
# works across Transformers releases, so use it when available.
try:
    import julia.router.encoder as _julia_encoder
    _julia_encoder.specialize_decision_encoder = lambda model: False
except Exception:
    pass
from julia import load_model
engine = load_model(
    model_dir,
    device=os.environ.get("SWOOPLET_JULIA_DEVICE", "cpu"),
    strict_encoding=True,
    max_length=8192,
    head_length=512,
)

class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def send_json(self, code, data):
        raw = json.dumps(data, ensure_ascii=False, allow_nan=False).encode("utf-8")
        self.send_response(code)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(raw)))
        self.send_header("Connection", "close")
        self.end_headers()
        try: self.wfile.write(raw)
        except Exception: pass
    def do_GET(self):
        if self.path.split("?", 1)[0] == "/health":
            self.send_json(200, {"ready": True, "local": True, "model": "julia"})
        else:
            self.send_json(404, {"error": "not found"})
    def do_POST(self):
        if self.path.split("?", 1)[0] != "/v1/systemone":
            self.send_json(404, {"error": "not found"}); return
        try:
            n = int(self.headers.get("Content-Length", "0") or 0)
            body = json.loads(self.rfile.read(n) or b"{}")
            state = body.get("state", "")
            questions = body.get("questions") or {}
            if not isinstance(questions, dict) or not questions:
                raise ValueError("questions must be an object")
            out = engine.predict(state=state, questions=questions)
            if not isinstance(out, dict) or "answers" not in out:
                raise ValueError("model returned unexpected output")
            self.send_json(200, out)
        except Exception as exc:
            self.send_json(400, {"error": str(exc)[:400]})
    def log_message(self, fmt, *args):
        pass

if __name__ == "__main__":
    ThreadingHTTPServer(("127.0.0.1", port), Handler).serve_forever()
"#
}

fn nano_server_script() -> &'static str {
    r#"#!/usr/bin/env python3
"""Local NanoJev server for Swooplet (127.0.0.1 only, no cloud).

Downloads and loads the NanoJev checkpoint locally, then serves the
POST /api/evaluate contract Swooplet's NanoJevDecider speaks. Runs on CPU
(float32) by default so it works on Linux, macOS and Windows; set
SWOOPLET_NANOJEV_DEVICE=cuda:0 to use a CUDA GPU when available.
"""
import json, math, os, sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

os.environ["HF_HUB_OFFLINE"] = "1"
os.environ["TRANSFORMERS_OFFLINE"] = "1"
os.environ["HF_HUB_DISABLE_TELEMETRY"] = "1"

root = Path(sys.argv[1]).expanduser().resolve()
port = int(sys.argv[2]) if len(sys.argv) > 2 else 18001

import torch
import torch.nn as nn
import torch.nn.functional as F
from safetensors.torch import load_file
from transformers import AutoConfig, AutoModel, AutoTokenizer

run_config = json.loads((root / "config.json").read_text(encoding="utf-8"))
set_head = run_config.get("set_head", "none")
max_length = int(run_config.get("max_length") or 512)

tokenizer = AutoTokenizer.from_pretrained(str(root / "tokenizer"), local_files_only=True, trust_remote_code=False)
if tokenizer.pad_token_id is None:
    tokenizer.pad_token = tokenizer.eos_token
body_config = AutoConfig.from_pretrained(str(root / "backbone_config"), local_files_only=True, trust_remote_code=False)
body_config.use_cache = False

class DecisionModel(nn.Module):
    def __init__(self, backbone, head):
        super().__init__()
        self.backbone = backbone
        hidden = backbone.config.hidden_size
        self.norm = nn.LayerNorm(hidden)
        self.scalar = nn.Linear(hidden, 1)
        self.set_head = head
        if head == "attention":
            self.set_project = nn.Linear(hidden + 1, 128)
            self.set_attention = nn.MultiheadAttention(128, 4, dropout=0.0, batch_first=True)
            self.set_output = nn.Linear(128, 1)

    def forward(self, examples, pad_token):
        paths = [ids for ex in examples for ids in ex["leaf_tokens"]]
        device = self.scalar.weight.device
        lengths = torch.tensor([len(ids) for ids in paths], device=device)
        width = int(lengths.max())
        tokens = torch.full((len(paths), width), pad_token, dtype=torch.long, device=device)
        for i, ids in enumerate(paths):
            tokens[i, :len(ids)] = torch.tensor(ids, device=device)
        attention = torch.arange(width, device=device)[None, :] < lengths[:, None]
        hidden = self.backbone(input_ids=tokens, attention_mask=attention, use_cache=False).last_hidden_state
        leaves = hidden[torch.arange(len(paths), device=device), lengths - 1]
        kmax = max(len(ex["candidate_ids"]) for ex in examples)
        h = leaves.new_zeros((len(examples), kmax, leaves.shape[-1]))
        valid = torch.zeros((len(examples), kmax), dtype=torch.bool, device=device)
        offset = 0
        for i, ex in enumerate(examples):
            n = len(ex["leaf_tokens"])
            h[i, :n] = leaves[offset:offset + n]
            valid[i, :len(ex["candidate_ids"])] = True
            offset += n
        h = self.norm(h)
        z = self.scalar(h).squeeze(-1).float()
        choice = torch.tensor([i for i, ex in enumerate(examples) if ex["type"] == "choice"], device=device)
        if self.set_head == "attention" and len(choice):
            log_k = valid[choice].sum(-1).float().log()[:, None, None].expand(-1, kmax, 1)
            u = self.set_project(torch.cat([h[choice], log_k.to(h.dtype)], dim=-1))
            mixed, _ = self.set_attention(u, u, u, key_padding_mask=~valid[choice], need_weights=False)
            delta = self.set_output(torch.tanh(u + mixed)).squeeze(-1).float()
            z = z.index_add(0, choice, delta)
        out = []
        for i, ex in enumerate(examples):
            if ex["type"] == "boolean":
                out.append(F.pad(torch.stack([z[i, 0] * 0, z[i, 0]]), (0, kmax - 2)))
            else:
                out.append(z[i])
        return torch.stack(out).masked_fill(~valid, -1e9), valid

requested = os.environ.get("SWOOPLET_NANOJEV_DEVICE", "cpu").strip() or "cpu"
if requested.startswith("cuda") and not torch.cuda.is_available():
    requested = "cpu"
device = torch.device(requested)
backbone = AutoModel.from_config(body_config, attn_implementation="sdpa", trust_remote_code=False).float()
model = DecisionModel(backbone, set_head)
weights = load_file(str(root / "best.safetensors"), device="cpu")
missing = model.load_state_dict(weights, strict=False)
if missing.missing_keys or missing.unexpected_keys:
    raise RuntimeError(f"checkpoint mismatch: missing={missing.missing_keys[:8]} unexpected={missing.unexpected_keys[:8]}")
del weights, backbone
model.to(device=device, dtype=torch.float32)
model.eval()


def nonempty_text(v):
    return isinstance(v, str) and bool(v.strip())


def validate_request(payload):
    if not isinstance(payload, dict) or set(payload) != {"states"}:
        raise ValueError('input must be exactly {"states": [...]}')
    states = payload["states"]
    if not isinstance(states, list) or not states or len(states) > 32:
        raise ValueError("states must be a non-empty array of at most 32 items")
    seen = set()
    for st in states:
        if not isinstance(st, dict) or set(st) != {"id", "state", "questions"}:
            raise ValueError("each state item must contain only id, state, questions")
        if not nonempty_text(st["id"]) or st["id"] in seen:
            raise ValueError("state id must be a unique non-empty string")
        seen.add(st["id"])
        if not isinstance(st["state"], (str, dict, list)) or not st["state"]:
            raise ValueError("state content must be a non-empty string, object or array")
        qs = st["questions"]
        if not isinstance(qs, dict) or not qs:
            raise ValueError("questions must be a non-empty object")
        for qid, q in qs.items():
            if not nonempty_text(qid) or not isinstance(q, dict):
                raise ValueError("question id must be a non-empty string and content an object")
            if set(q) - {"type", "instructions", "criteria"}:
                raise ValueError(f"{st['id']}:{qid} has unsupported question fields")
            typ = q.get("type")
            if typ not in {"boolean", "choice", "score"} or not nonempty_text(q.get("instructions")):
                raise ValueError(f"{st['id']}:{qid} has invalid type or instructions")
            if typ == "boolean":
                if "criteria" in q:
                    crit = q["criteria"]
                    if not isinstance(crit, dict) or set(crit) - {"false", "true"} or not all(nonempty_text(v) for v in crit.values()):
                        raise ValueError("boolean criteria must only contain false/true non-empty strings")
            elif typ == "choice":
                crit = q.get("criteria")
                if not isinstance(crit, dict) or not 2 <= len(crit) <= 255 or not all(nonempty_text(k) and nonempty_text(v) for k, v in crit.items()):
                    raise ValueError("choice criteria must be an object of 2-255 non-empty strings")
            else:
                crit = q.get("criteria")
                if not isinstance(crit, list) or not 2 <= len(crit) <= 10 or not all(nonempty_text(v) for v in crit):
                    raise ValueError("score criteria must be an array of 2-10 non-empty strings")
    return states


def prepare_examples(states):
    examples = []
    for row in states:
        for qid, q in row["questions"].items():
            typ = q["type"]
            if typ == "boolean":
                ids, texts = ["false", "true"], ["The proposition is true."]
            elif typ == "choice":
                ids = list(q["criteria"])
                texts = [f"{key}: {q['criteria'][key]}" for key in ids]
            else:
                ids = [str(i) for i in range(len(q["criteria"]))]
                texts = q["criteria"]
            segments = [f"State:\n{row['state']}\n", f"Question type: {typ}\nQuestion:\n{q['instructions']}\n"]
            if typ == "boolean" and "criteria" in q:
                for key, label in (("false", "False"), ("true", "True")):
                    if key in q["criteria"]:
                        segments[1] += f"{label} criterion: {q['criteria'][key]}\n"
            prefix = sum([tokenizer.encode(t, add_special_tokens=False) for t in segments], [])
            leaves = [prefix + tokenizer.encode(f"Candidate:\n{t}\nDecision:", add_special_tokens=False) + [tokenizer.eos_token_id] for t in texts]
            largest = max(map(len, leaves))
            if largest > max_length:
                raise ValueError(f"{row['id']}:{qid} candidate path is {largest} tokens, over max_length={max_length}")
            examples.append({"id": f"{row['id']}:{qid}", "state_id": row["id"], "qid": qid, "type": typ,
                             "candidate_ids": ids, "candidate_texts": texts, "leaf_tokens": leaves})
    return examples


def answer_from_probabilities(example, probabilities):
    ids = example["candidate_ids"]
    if len(probabilities) != len(ids) or not all(math.isfinite(p) and 0 <= p <= 1 for p in probabilities):
        raise ValueError("model produced invalid probabilities")
    if abs(math.fsum(probabilities) - 1.0) > 1e-4:
        raise ValueError("model probabilities do not sum to 1")
    best = max(range(len(ids)), key=probabilities.__getitem__)
    result = {"type": example["type"], "probabilities": dict(zip(ids, probabilities))}
    if example["type"] == "boolean":
        result.update(p_true=probabilities[1], value=bool(best))
    elif example["type"] == "choice":
        result.update(choice=ids[best], value=ids[best])
    else:
        result.update(score=math.fsum(i * p for i, p in enumerate(probabilities)), level=best,
                      value=math.fsum(i * p for i, p in enumerate(probabilities)))
    return result


def evaluate(payload):
    states = validate_request(payload)
    examples = prepare_examples(states)
    outputs = {st["id"]: {"id": st["id"], "answers": {}} for st in states}
    with torch.inference_mode():
        logits, _ = model(examples, tokenizer.pad_token_id)
    for example, values in zip(examples, logits):
        k = len(example["candidate_ids"])
        scores = values[:k].float()
        if not torch.isfinite(scores).all():
            raise ValueError("model produced non-finite logits")
        probs = scores.softmax(-1).cpu().tolist()
        outputs[example["state_id"]]["answers"][example["qid"]] = answer_from_probabilities(example, probs)
    return {"schema_version": "openjev-toy-inference-v1", "execution": {"device": str(device), "network_model_calls": 0},
            "states": list(outputs.values())}


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def send_json(self, code, data):
        raw = json.dumps(data, ensure_ascii=False, allow_nan=False).encode("utf-8")
        self.send_response(code)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(raw)))
        self.send_header("Connection", "close")
        self.end_headers()
        try: self.wfile.write(raw)
        except Exception: pass
    def do_GET(self):
        if self.path.split("?", 1)[0] in ("/api/health", "/health"):
            self.send_json(200, {"ready": True, "local": True, "model": "nanojev", "device": str(device)})
        else:
            self.send_json(404, {"error": "not found"})
    def do_POST(self):
        if self.path.split("?", 1)[0] != "/api/evaluate":
            self.send_json(404, {"error": "not found"}); return
        try:
            n = int(self.headers.get("Content-Length", "0") or 0)
            if n <= 0 or n > 4_000_000:
                raise ValueError("invalid request size")
            body = json.loads(self.rfile.read(n))
            self.send_json(200, evaluate(body))
        except Exception as exc:
            self.send_json(400, {"error": str(exc)[:400]})
    def log_message(self, fmt, *args):
        pass


if __name__ == "__main__":
    ThreadingHTTPServer(("127.0.0.1", port), Handler).serve_forever()
"#
}

fn write_server_script(app: &AppHandle, kind: &str) -> Result<(), String> {
    let root = root(app);
    std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    let name = match kind { "julia" => "julia_server.py", "laya" => "laya_server.py", _ => "nanojev_server.py" };
    let text = match kind { "julia" => julia_server_script(), "laya" => laya_server_script(), _ => nano_server_script() };
    std::fs::write(root.join(name), text).map_err(|e| e.to_string())?;
    Ok(())
}

fn health_ok(kind: &str, url: &str) -> bool {
    let path = if kind == "nanojev" { "/api/health" } else { "/health" };
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_connect(Some(Duration::from_millis(400))).timeout_global(Some(Duration::from_secs(1))).http_status_as_error(false).build().into();
    agent.get(format!("{url}{path}")).call().is_ok_and(|mut r| r.status().as_u16() == 200)
}

/// Start the local server for a downloaded model and return its local URL.
pub fn ensure_server(app: &AppHandle, kind: &str) -> Result<String, String> {
    if !known(kind) {
        return Err("Unknown local model".into());
    }
    let url = default_url(kind);
    if health_ok(kind, &url) {
        return Ok(url);
    }
    let dir = model_dir(app, kind);
    if !model_present(&dir, kind) {
        return Err(format!("{} is not downloaded yet. Tap Download in Settings first", display_name(kind)));
    }
    if !venv_python(app).exists() {
        return Err("The local Python runtime is not ready yet; tap Download to finish setup".into());
    }
    write_server_script(app, kind)?;
    let root = root(app);
    let script = root.join(match kind { "julia" => "julia_server.py", "laya" => "laya_server.py", _ => "nanojev_server.py" });
    let port = match kind { "julia" => JULIA_PORT, "laya" => LAYA_PORT, _ => NANO_PORT };
    let log = std::fs::OpenOptions::new().create(true).append(true).open(root.join(format!("{kind}-server.log"))).map_err(|e| e.to_string())?;
    let err = log.try_clone().map_err(|e| e.to_string())?;
    let mut child = Command::new(venv_python(app))
        .arg(&script).arg(&dir).arg(port.to_string())
        .env("PYTHONUNBUFFERED", "1")
        .env("SWOOPLET_LAYA_DEVICE", "cpu")
        .env("SWOOPLET_JULIA_DEVICE", "cpu")
        .stdin(Stdio::null()).stdout(Stdio::from(log)).stderr(Stdio::from(err))
        .spawn()
        .map_err(|e| format!("Could not start local model server: {e}"))?;
    {
        let mut map = children().lock().unwrap();
        if let Some(mut old) = map.remove(kind) { let _ = old.kill(); }
        map.insert(kind.to_string(), child);
    }
    let deadline = Instant::now() + Duration::from_secs(120);
    while Instant::now() < deadline {
        if health_ok(kind, &url) {
            return Ok(url);
        }
        // check whether the child died
        {
            let mut map = children().lock().unwrap();
            if let Some(c) = map.get_mut(kind) {
                if let Ok(Some(st)) = c.try_wait() {
                    map.remove(kind);
                    return Err(format!("Local {} server stopped during startup ({st}); see {}-server.log", kind, kind));
                }
            } else {
                return Err(format!("Local {kind} server is not running"));
            }
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Err(format!("Local {} server did not become ready in time; see {}-server.log", kind, kind))
}

/// Start the saved local classifier server again when Swooplet launches.
pub fn autostart(app: &AppHandle) {
    let s = app.state::<crate::App>().set();
    let kind = s.classifier.trim().to_lowercase();
    let kind = if kind == "julia-1" { "julia".to_string() } else { kind };
    if !known(&kind) { return; }
    let dir = model_dir(app, kind.as_str());
    if !model_present(&dir, kind.as_str()) || !venv_python(app).exists() { return; }
    if let Err(e) = ensure_server(app, &kind) {
        eprintln!("local model autostart: {e}");
    }
}

/// Local model action from Settings: make sure it is running and return URL/message.
pub fn use_model(app: &AppHandle, kind: &str) -> Result<Value, String> {
    if !known(kind) {
        return Err("Unknown local model".into());
    }
    let url = ensure_server(app, kind)?;
    let name = display_name(kind);
    Ok(json!({"url": url, "message": format!("{name} is running locally")}))
}

#[cfg(test)]
mod tests {
    #[test]
    fn local_model_definitions_are_present() {
        assert!(super::laya_server_script().contains("/v1/systemone"));
        assert!(super::nano_server_script().contains("/api/evaluate"));
        assert!(super::julia_server_script().contains("/v1/systemone"));
        assert!(super::julia_server_script().contains("specialize_decision_encoder"));
        assert!(super::laya_files().iter().any(|(n, _)| *n == "model.safetensors"));
        assert!(super::nano_files().iter().any(|(n, _)| *n == "best.safetensors"));
        assert!(super::julia_files().iter().any(|(n, _)| *n == "model.safetensors"));
        assert!(super::julia_files().iter().any(|(n, _)| *n == "julia/router/engine.py"));
        assert_eq!(super::default_url("julia"), "http://127.0.0.1:18002");
    }
}
