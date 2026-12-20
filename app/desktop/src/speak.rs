//! Local speak-back using Kokoro TTS (bf_emma voice preset).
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
/// Bumped by every hush so a reply synthesized for an interrupted answer
/// cannot start playing after the person stopped or barged in.
static EPOCH: AtomicU64 = AtomicU64::new(0);
/// Token of the reply currently being synthesized (0 when none). `hush`
/// clears it so stale work is never mistaken for live speech.
static ACTIVE: AtomicU64 = AtomicU64::new(0);
static NEXT: AtomicU64 = AtomicU64::new(0);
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

fn epoch() -> u64 {
    EPOCH.load(SeqCst)
}
fn current(epoch: u64) -> bool {
    EPOCH.load(SeqCst) == epoch
}
fn begin_active() -> u64 {
    let token = NEXT.fetch_add(1, SeqCst) + 1;
    let _ = ACTIVE.compare_exchange(0, token, SeqCst, SeqCst);
    token
}
fn end_active(token: u64) {
    let _ = ACTIVE.compare_exchange(token, 0, SeqCst, SeqCst);
}
/// A reply is still being synthesized for the speaker or the phone.
pub fn active() -> bool {
    ACTIVE.load(SeqCst) != 0
}
/// Stop whatever is being spoken right now and cancel replies still being synthesized.
pub fn hush() {
    EPOCH.fetch_add(1, SeqCst);
    ACTIVE.store(0, SeqCst);
    let taken = child().lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(mut c) = taken {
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

fn play(app: &AppHandle, wav: &PathBuf, text: &str, wanted: u64) -> Result<(), String> {
    let mut candidates: Vec<(&str, Vec<String>)> = Vec::new();
    if cfg!(target_os = "macos") {
        candidates.push(("/usr/bin/afplay", vec![wav.display().to_string()]));
    } else if cfg!(target_os = "windows") {
        let ps = format!("(New-Object Media.SoundPlayer '{}').PlaySync()", wav.display().to_string().replace('\'', "''"));
        candidates.push(("powershell", vec!["-NoProfile".into(), "-Command".into(), ps]));
    } else {
        // Route TTS through the echo-cancel sink when present, so PipeWire
        // has the reference signal to cancel our own voice from the mic.
        let sink = crate::echo::playback_sink();
        let mut pa = vec![];
        if let Some(sink) = sink {
            pa.push(format!("--device={sink}"));
        }
        pa.push(wav.display().to_string());
        candidates.push(("paplay", pa));
        let mut pw = vec![];
        if let Some(sink) = sink {
            pw.push(format!("--target={sink}"));
        }
        pw.push("--latency=50ms".into());
        pw.push(wav.display().to_string());
        candidates.push(("pw-play", pw));
        for (bin, args) in [
            ("aplay", vec!["-q".into()]),
            ("ffplay", vec!["-nodisp".into(), "-autoexit".into(), "-loglevel".into(), "quiet".into()]),
        ] {
            let mut a = args;
            a.push(wav.display().to_string());
            candidates.push((bin, a));
        }
    }
    let mut last_err = "No audio player found".to_string();
    let seconds = wav_seconds(wav);
    for (bin, args) in candidates {
        // Keep the child slot locked across the cancellation check, spawn and
        // state update: a concurrent hush either bumps the epoch before we
        // check (we skip) or waits for the slot and kills the new child.
        let mut slot = child().lock().unwrap_or_else(|e| e.into_inner());
        if !current(wanted) {
            return Ok(());
        }
        match Command::new(bin).args(&args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
            Ok(c) => {
                *slot = Some(c);
                // The microphone stays open while Swooplet works and speaks
                // (full duplex). Without AEC it is ducked for the length of
                // the sound, plus a little; with AEC it stays at full gain.
                let s = app.state::<crate::App>();
                *s.spoken.lock().unwrap() = text.to_string();
                if let Some(secs) = seconds {
                    let span = std::time::Duration::from_millis((secs * 1000.0) as u64 + 350);
                    *s.speech_ends.lock().unwrap() = Some(std::time::Instant::now() + span);
                    let _ = s.mic.send(crate::mic::Order::Echo(span));
                }
                return Ok(());
            }
            Err(e) => last_err = format!("{bin}: {e}"),
        }
    }
    Err(last_err)
}

/// How long a WAV file plays, from its header chunks and byte rate.
fn wav_seconds(path: &PathBuf) -> Option<f64> {
    wav_seconds_of(&std::fs::read(path).ok()?)
}

fn wav_seconds_of(b: &[u8]) -> Option<f64> {
    if b.len() < 12 || &b[0..4] != b"RIFF" || &b[8..12] != b"WAVE" {
        return None;
    }
    let u32at = |i: usize| -> Option<u32> {
        Some(u32::from_le_bytes([*b.get(i)?, *b.get(i + 1)?, *b.get(i + 2)?, *b.get(i + 3)?]))
    };
    let mut at = 12;
    let mut byte_rate = 0u32;
    while at + 8 <= b.len() {
        let id = b.get(at..at + 4)?;
        let len = u32at(at + 4)? as usize;
        if id == b"fmt " && len >= 12 {
            byte_rate = u32at(at + 16)?;
        } else if id == b"data" {
            if byte_rate == 0 {
                return None;
            }
            let data_len = len.min(b.len().saturating_sub(at + 8));
            return Some(data_len as f64 / byte_rate as f64);
        }
        at = at.checked_add(8)?.checked_add(len)?.checked_add(len & 1)?;
    }
    None
}

/// Is the voice on this computer? The marker is left when its runtime was set up.
pub fn voice_ready(app: &AppHandle) -> bool {
    let root = crate::local_models::root(app);
    root.join("kokoro.ok").exists() && python_path(app).exists()
}

/// Starts the persistent Kokoro worker early so the first reply is quick.
pub fn warm(app: &AppHandle) {
    if !voice_ready(app) {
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

/// Synthesize locally with Kokoro bf_emma and send it only to paired phones.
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
    // A local reply is a new answer: hush whatever was playing or queued.
    // A phone-only completion must not cut off the reply spoken locally.
    if local {
        crate::hush_voice(app);
    } else if !to_phone {
        return;
    }
    let wanted = epoch();
    let token = begin_active();
    let app = app.clone();
    let spoken = text.clone();
    std::thread::spawn(move || {
        match synthesize(&app, &text) {
            Ok(wav) => {
                if !current(wanted) {
                    end_active(token);
                    return; // stopped or barged in while synthesizing
                }
                if to_phone {
                    if let Ok(bytes) = std::fs::read(&wav) {
                        if current(wanted) {
                            app.state::<crate::App>().phones.tell_audio(bytes);
                        }
                    }
                }
                if play_local {
                    if let Err(e) = play(&app, &wav, &spoken, wanted) {
                        log_line(&app, &format!("[speak] play failed: {e}"));
                    }
                }
            }
            Err(e) => log_line(&app, &format!("[speak] {e}")),
        }
        end_active(token);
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
    #[test]
    fn hush_invalidates_pending_speech() {
        let pending = epoch();
        assert!(current(pending));
        hush();
        assert!(!current(pending), "a reply still synthesizing must not play after a hush");
        let fresh = epoch();
        assert!(current(fresh));
        assert!(!current(pending));
    }
    #[test]
    fn hush_clears_pending_activity_and_stale_workers_cannot_clear_newer_speech() {
        let old = begin_active();
        assert!(active());
        hush();
        assert!(!active(), "a hush clears pending synthesis at once");
        let fresh = begin_active();
        assert!(active());
        end_active(old);
        assert!(active(), "an older worker finishing must not clear newer speech");
        end_active(fresh);
        assert!(!active());
    }
    #[test]
    fn wav_seconds_reads_header() {
        // 24 kHz mono 16-bit, 96000 bytes = 2.0 seconds
        let mut b = vec![0u8; 44];
        b[0..4].copy_from_slice(b"RIFF");
        b[8..12].copy_from_slice(b"WAVE");
        b[12..16].copy_from_slice(b"fmt ");
        b[16..20].copy_from_slice(&16u32.to_le_bytes());
        b[20..22].copy_from_slice(&1u16.to_le_bytes());
        b[22..24].copy_from_slice(&1u16.to_le_bytes());
        b[24..28].copy_from_slice(&24000u32.to_le_bytes());
        b[28..32].copy_from_slice(&48000u32.to_le_bytes());
        b[32..34].copy_from_slice(&2u16.to_le_bytes());
        b[34..36].copy_from_slice(&16u16.to_le_bytes());
        b[36..40].copy_from_slice(b"data");
        b[40..44].copy_from_slice(&96000u32.to_le_bytes());
        b.extend(vec![0u8; 96000]);
        assert!((wav_seconds_of(&b).unwrap() - 2.0).abs() < 1e-9);
        assert_eq!(wav_seconds_of(b"nope"), None);
    }
}
