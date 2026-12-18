//! Local speak-back using Kokoro TTS (af_heart voice preset).
//! The Python runtime and model live in Swooplet's data folder; speech is
//! synthesized locally and played by the system audio player.
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::{Mutex, OnceLock};
use tauri::{AppHandle, Manager};

static CHILD: OnceLock<Mutex<Option<Child>>> = OnceLock::new();
static WORKER: OnceLock<Mutex<Option<Worker>>> = OnceLock::new();
static WARMED: AtomicBool = AtomicBool::new(false);
static SEQ: AtomicU64 = AtomicU64::new(0);
struct Worker {
    child: Child,
    stdin: ChildStdin,
    out: BufReader<ChildStdout>,
}
fn child() -> &'static Mutex<Option<Child>> {
    CHILD.get_or_init(|| Mutex::new(None))
}
fn worker() -> &'static Mutex<Option<Worker>> {
    WORKER.get_or_init(|| Mutex::new(None))
}

/// Stop whatever is being spoken right now.
pub fn hush() {
    if let Some(mut c) = child().lock().unwrap().take() {
        let _ = c.kill();
        let _ = c.wait();
    }
}

/// Strip markdown so the spoken result is the pure answer, not formatting.
pub fn clean(text: &str) -> String {
    let mut out = String::new();
    for line in text.lines() {
        let mut l = line.trim().to_string();
        while l.starts_with('#') || l.starts_with('>') {
            l = l[1..].trim_start().to_string();
        }
        if let Some(rest) = l.strip_prefix("- ").or_else(|| l.strip_prefix("* ")).or_else(|| l.strip_prefix("• ")) {
            l = rest.to_string();
        }
        let l = l.replace("**", "").replace("__", "").replace('`', "").replace('*', "");
        let l = l.trim();
        if !l.is_empty() {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(l);
        }
    }
    // keep a spoken reply short and natural
    let capped: String = out.chars().take(900).collect();
    capped
}

fn python_path(app: &AppHandle) -> PathBuf {
    let root = crate::local_models::root(app);
    if cfg!(target_os = "windows") {
        root.join("venv").join("Scripts").join("python.exe")
    } else {
        root.join("venv").join("bin").join("python")
    }
}

fn log_line(app: &AppHandle, msg: &str) {
    let path = crate::local_models::root(app).join("speak.log");
    if let Some(p) = path.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        use std::io::Write;
        let _ = writeln!(f, "{msg}");
    }
}

fn play(app: &AppHandle, wav: &PathBuf) -> Result<(), String> {
    let mut candidates: Vec<(&str, Vec<String>)> = Vec::new();
    if cfg!(target_os = "macos") {
        candidates.push(("/usr/bin/afplay", vec![wav.display().to_string()]));
    } else if cfg!(target_os = "windows") {
        let ps = format!("(New-Object Media.SoundPlayer '{}').PlaySync()", wav.display().to_string().replace('\'', "''"));
        candidates.push(("powershell", vec!["-NoProfile".into(), "-Command".into(), ps]));
    } else {
        for (bin, args) in [
            ("paplay", vec![]),
            ("pw-play", vec![]),
            ("aplay", vec!["-q".into()]),
            ("ffplay", vec!["-nodisp".into(), "-autoexit".into(), "-loglevel".into(), "quiet".into()]),
        ] {
            let mut a = args;
            a.push(wav.display().to_string());
            candidates.push((bin, a));
        }
    }
    let mut last_err = "No audio player found".to_string();
    for (bin, args) in candidates {
        match Command::new(bin).args(&args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
            Ok(c) => {
                *child().lock().unwrap() = Some(c);
                return Ok(());
            }
            Err(e) => last_err = format!("{bin}: {e}"),
        }
    }
    let _ = app;
    Err(last_err)
}

/// Starts the persistent Kokoro worker early so the first reply is quick.
pub fn warm(app: &AppHandle) {
    let root = crate::local_models::root(app);
    if !root.join("kokoro.ok").exists() || !python_path(app).exists() {
        return;
    }
    if WARMED.swap(true, SeqCst) {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        let mut slot = worker().lock().unwrap();
        if let Err(e) = ensure_worker(&app, &mut slot) {
            log_line(&app, &format!("[speak] warm: {e}"));
        }
    });
}

fn spawn_worker(app: &AppHandle) -> Result<Worker, String> {
    let root = crate::local_models::root(app);
    let script = root.join("kokoro_worker.py");
    std::fs::write(&script, include_str!("../tts_worker.py")).map_err(|e| e.to_string())?;
    let py = python_path(app);
    let hf = root.join("kokoro").join("hf");
    let log = std::fs::OpenOptions::new().create(true).append(true).open(root.join("speak.log")).map_err(|e| e.to_string())?;
    let err = log.try_clone().map_err(|e| e.to_string())?;
    let mut child = Command::new(&py)
        .arg(&script)
        .env("SWOOPLET_KOKORO_HF", &hf)
        .env("HF_HOME", &hf)
        .env("HF_HUB_CACHE", hf.join("hub"))
        .env("HF_HUB_OFFLINE", "1")
        .env("PYTHONUNBUFFERED", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(err))
        .spawn()
        .map_err(|e| format!("Could not start Kokoro: {e}"))?;
    let stdin = child.stdin.take().ok_or("Kokoro stdin did not open")?;
    let stdout = child.stdout.take().ok_or("Kokoro stdout did not open")?;
    let mut out = BufReader::new(stdout);
    let mut line = String::new();
    loop {
        line.clear();
        let n = out.read_line(&mut line).map_err(|e| e.to_string())?;
        if n == 0 {
            let _ = child.kill();
            return Err("Kokoro stopped while loading".into());
        }
        if line.trim() == "READY" {
            break;
        }
    }
    Ok(Worker { child, stdin, out })
}

fn ensure_worker(app: &AppHandle, slot: &mut Option<Worker>) -> Result<(), String> {
    if slot.as_mut().is_some_and(|w| matches!(w.child.try_wait(), Ok(None))) {
        return Ok(());
    }
    *slot = None;
    *slot = Some(spawn_worker(app)?);
    Ok(())
}

fn synthesize(app: &AppHandle, text: &str) -> Result<PathBuf, String> {
    let root = crate::local_models::root(app);
    std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    let py = python_path(app);
    let marker = root.join("kokoro.ok");
    if !py.exists() || !marker.exists() {
        let py2 = crate::local_models::ensure_kokoro(app)?;
        std::fs::write(&marker, "ok").map_err(|e| e.to_string())?;
        if !py2.exists() {
            return Err("Kokoro runtime is not ready".into());
        }
    }
    let dir = root.join("tts");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let id = format!("{}-{}", std::process::id(), SEQ.fetch_add(1, SeqCst));
    let text_file = dir.join(format!("text-{id}.txt"));
    let wav = dir.join(format!("reply-{id}.wav"));
    std::fs::write(&text_file, text).map_err(|e| e.to_string())?;
    let mut slot = worker().lock().unwrap();
    ensure_worker(app, &mut slot)?;
    let w = slot.as_mut().ok_or("Kokoro is not running")?;
    writeln!(w.stdin, "{}\t{}", text_file.display(), wav.display()).map_err(|e| e.to_string())?;
    w.stdin.flush().map_err(|e| e.to_string())?;
    let mut line = String::new();
    loop {
        line.clear();
        let n = w.out.read_line(&mut line).map_err(|e| e.to_string())?;
        if n == 0 {
            *slot = None;
            return Err("Kokoro stopped while speaking; see speak.log".into());
        }
        let l = line.trim();
        if l.starts_with("OK ") {
            break;
        }
        if let Some(e) = l.strip_prefix("ERR ") {
            return Err(format!("Kokoro: {e}"));
        }
    }
    if !wav.is_file() {
        return Err("Kokoro did not write a wav file".into());
    }
    // keep the old fixed name for tools/tests that look for reply.wav
    let _ = std::fs::copy(&wav, dir.join("reply.wav"));
    let _ = std::fs::remove_file(&text_file);
    Ok(wav)
}

/// Speak a reply in the background. Failures are logged and never block the UI.
pub fn say(app: &AppHandle, raw: &str) {
    speak_inner(app, raw, true);
}

/// Synthesize locally with Kokoro af_heart and send it only to paired phones.
/// The phone's own system voice is never wanted when the computer can talk.
pub fn say_to_phone(app: &AppHandle, raw: &str) {
    speak_inner(app, raw, false);
}

fn speak_inner(app: &AppHandle, raw: &str, local: bool) {
    let s = app.state::<crate::App>();
    let set = s.set();
    let play_local = local && set.speak;
    let to_phone = s.phones.any();
    if !play_local && !to_phone {
        return;
    }
    let text = clean(raw);
    if text.trim().is_empty() {
        return;
    }
    hush();
    let app = app.clone();
    std::thread::spawn(move || match synthesize(&app, &text) {
        Ok(wav) => {
            if to_phone {
                if let Ok(bytes) = std::fs::read(&wav) {
                    app.state::<crate::App>().phones.tell_audio(bytes);
                }
            }
            if play_local {
                if let Err(e) = play(&app, &wav) {
                    log_line(&app, &format!("[speak] play failed: {e}"));
                }
            }
        }
        Err(e) => log_line(&app, &format!("[speak] {e}")),
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cleans_markdown_before_speaking() {
        let s = clean("# Title\n- **one** thing\n- `two`");
        assert_eq!(s, "Title\none thing\ntwo");
        assert!(clean("   ").is_empty());
    }
}
