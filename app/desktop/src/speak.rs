//! Local speak-back using Kokoro TTS (af_heart voice preset).
//! The Python runtime and model live in Swooplet's data folder; speech is
//! synthesized locally and played by the system audio player.
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, OnceLock};
use tauri::{AppHandle, Manager};

static CHILD: OnceLock<Mutex<Option<Child>>> = OnceLock::new();
fn child() -> &'static Mutex<Option<Child>> {
    CHILD.get_or_init(|| Mutex::new(None))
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

fn synthesize(app: &AppHandle, text: &str) -> Result<PathBuf, String> {
    let root = crate::local_models::root(app);
    std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    let script = root.join("kokoro_tts.py");
    std::fs::write(&script, include_str!("../tts.py")).map_err(|e| e.to_string())?;
    let py = python_path(app);
    let marker = root.join("kokoro.ok");
    if !py.exists() || !marker.exists() {
        let py2 = crate::local_models::ensure_kokoro(app)?;
        std::fs::write(&marker, "ok").map_err(|e| e.to_string())?;
        if !py2.exists() {
            return Err("Kokoro runtime is not ready".into());
        }
    }
    let py = python_path(app);
    let dir = root.join("tts");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let text_file = dir.join("text.txt");
    let wav = dir.join("reply.wav");
    std::fs::write(&text_file, text).map_err(|e| e.to_string())?;
    let log = std::fs::OpenOptions::new().create(true).append(true).open(root.join("speak.log")).map_err(|e| e.to_string())?;
    let err = log.try_clone().map_err(|e| e.to_string())?;
    let status = Command::new(&py)
        .arg(&script)
        .arg(&text_file)
        .arg(&wav)
        .env("SWOOPLET_KOKORO_HF", root.join("kokoro").join("hf"))
        .env("PYTHONUNBUFFERED", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(err))
        .status()
        .map_err(|e| format!("Could not run Kokoro: {e}"))?;
    if !status.success() {
        return Err(format!("Kokoro exited with {status}; see speak.log"));
    }
    if !wav.is_file() {
        return Err("Kokoro did not write a wav file".into());
    }
    Ok(wav)
}

/// Speak a reply in the background. Failures are logged and never block the UI.
pub fn say(app: &AppHandle, raw: &str) {
    let s = app.state::<crate::App>();
    let set = s.set();
    let to_phone = s.phones.any();
    if !set.speak && !to_phone {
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
            if set.speak {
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
