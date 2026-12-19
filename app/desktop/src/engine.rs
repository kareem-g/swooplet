//! Starts the model (llama-server) on this computer and watches its memory use.
use crate::settings::Settings;
use std::fs;
use std::hash::{BuildHasher, Hasher};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use swooplet_brain::net::Model;

/// Start only with this much memory free, and stop before the computer runs out (in percent).
const START: u32 = 30;
const STOP: u32 = 8;

#[derive(Clone, Default)]
pub struct Engine(Arc<Mutex<Option<Child>>>);

pub struct Files {
    pub server: PathBuf,
    pub model: PathBuf,
    /// eyes and ears
    pub senses: PathBuf,
}
/// Engine, model, and eyes and ears: the chosen files, or else the ones in the app's own folder.
pub fn look(folder: &Path, beside: &Path, s: &Settings) -> [Result<PathBuf, String>; 3] {
    let chosen = |p: &str| (!p.is_empty()).then(|| Some(PathBuf::from(p)).filter(|p| p.is_file()).ok_or(format!("{p} is gone")));
    let in_folder = |d: &Path| -> Vec<PathBuf> {
        let mut all: Vec<PathBuf> = fs::read_dir(d).map(|d| d.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "gguf")).collect()).unwrap_or_default();
        all.sort_by_key(|p| fs::metadata(p).map(|m| m.len()).unwrap_or(u64::MAX)); // the smallest fits most computers
        all
    };
    // the person's own folder first, then what came with the app or with the model's own package
    let ggufs = [folder, &beside.join("models"), Path::new("/usr/share/swooplet/models")].into_iter().map(in_folder).find(|g| !g.is_empty()).unwrap_or_default();
    let is_senses = |p: &&PathBuf| p.file_name().is_some_and(|n| n.to_string_lossy().contains("mmproj"));
    let exe = if cfg!(windows) { "llama-server.exe" } else { "llama-server" };
    let server = || [beside.join("engine").join(exe), folder.join("engine").join(exe)].into_iter().find(|p| p.is_file()).ok_or("The engine is missing".to_string());
    [
        chosen(&s.engine).unwrap_or_else(server),
        chosen(&s.model).unwrap_or_else(|| ggufs.iter().find(|p| !is_senses(p)).cloned().ok_or("The Swooplet model is not on this computer yet".into())),
        chosen(&s.senses).unwrap_or_else(|| ggufs.iter().find(is_senses).cloned().ok_or("The part of the model that sees and hears is missing".into())),
    ]
}
pub fn find(folder: &Path, beside: &Path, s: &Settings) -> Result<Files, String> {
    let [server, model, senses] = look(folder, beside, s);
    Ok(Files { model: model?, senses: senses?, server: server? })
}

/// How much memory is free, in percent.
pub fn free_memory() -> Option<u32> {
    if cfg!(target_os = "macos") {
        let o = Command::new("/usr/sbin/sysctl").args(["-n", "kern.memorystatus_level"]).output().ok()?;
        return String::from_utf8(o.stdout).ok()?.trim().parse().ok();
    }
    let t = fs::read_to_string("/proc/meminfo").ok()?;
    let of = |name: &str| t.lines().find(|l| l.starts_with(name))?.split_whitespace().nth(1)?.parse::<u64>().ok();
    Some((of("MemAvailable:")? * 100 / of("MemTotal:")?.max(1)) as u32)
}
fn secret() -> String {
    (0..2).map(|_| format!("{:016x}", std::collections::hash_map::RandomState::new().build_hasher().finish())).collect()
}

impl Engine {
    /// Returns when the model is ready for questions.
    pub fn start(&self, f: &Files) -> Result<Model, String> {
        if let Some(m) = free_memory().filter(|&m| m < START) {
            return Err(format!("Only {m}% of the memory is free. Close some programs first"));
        }
        let port = TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map_err(|e| e.to_string())?.port();
        let key = secret();
        // a small helper holds a line to this app: when the app ends in any way, even a crash, the model ends too.
        // It does not listen in the middle of a picture, so after a second it is ended without asking
        #[cfg(unix)]
        let mut c = {
            let mut c = Command::new("/bin/sh");
            c.args(["-c", "exec 3<&0; \"$@\" </dev/null 3<&- & p=$!; (read _ <&3; kill $p; sleep 1; kill -9 $p) 2>/dev/null & k=$!; exec 3<&-; wait $p; kill $k", "swooplet-model"]).arg(&f.server);
            if let Some(d) = f.server.parent().filter(|_| cfg!(target_os = "linux")) {
                c.env("LD_LIBRARY_PATH", d);
            }
            c
        };
        #[cfg(windows)]
        let mut c = Command::new(&f.server);
        c.arg("-m").arg(&f.model).arg("--mmproj").arg(&f.senses);
        // Keep a small host-side prompt cache: the model-first router system prompt
        // and action prefix are stable across requests, so caching them removes the
        // multi-second re-prefill that made every live command feel turn-based.
        c.args("-c 4096 -np 1 -ngl 99 -b 1024 -ub 1024 --cache-ram 512 --image-max-tokens 600 --no-webui --host 127.0.0.1 --port".split(' ')).arg(port.to_string());
        c.env("LLAMA_API_KEY", &key).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000); // no black window
        self.stop();
        *self.0.lock().unwrap() = Some(c.spawn().map_err(|e| format!("The engine does not start: {e}"))?);
        let (mut m, t) = (Model::new(port, &key), Instant::now());
        while t.elapsed() < Duration::from_secs(120) {
            if m.ready() {
                return Ok(m);
            }
            match self.0.lock().unwrap().as_mut().map(|c| c.try_wait()) {
                Some(Ok(None)) => {}
                _ => return Err("The engine stopped while it was starting".into()),
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        self.stop();
        Err("The model took too long to start".into())
    }
    /// True as long as the model runs. Ends it when the computer is nearly out of memory.
    pub fn healthy(&self) -> Result<bool, String> {
        let running = self.0.lock().unwrap().as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None)));
        if running && free_memory().is_some_and(|m| m < STOP) {
            self.stop();
            return Err("I stopped the model because the memory was nearly full".into());
        }
        Ok(running)
    }
    pub fn stop(&self) {
        if let Some(mut c) = self.0.lock().unwrap().take() {
            drop(c.stdin.take()); // lets go of the line
            let t = Instant::now();
            while cfg!(unix) && t.elapsed() < Duration::from_secs(3) && matches!(c.try_wait(), Ok(None)) {
                std::thread::sleep(Duration::from_millis(20));
            }
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    fn running(pid: &str) -> bool {
        Command::new("kill").args(["-0", pid]).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
    }
    /// The model has to end with the app, also when the app crashes.
    #[test]
    fn model_ends_with_the_app() {
        let d = std::env::temp_dir().join(format!("swooplet-engine-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let (server, note) = (d.join("server"), d.join("pid"));
        fs::write(&server, format!("#!/bin/sh\necho $$ > '{}'\ntrap '' TERM\nwhile :; do sleep 0.2; done\n", note.display())).unwrap();
        Command::new("chmod").arg("755").arg(&server).status().unwrap();
        let e = Engine::default();
        let other = e.clone();
        let t = std::thread::spawn(move || other.start(&Files { server, model: "m".into(), senses: "s".into() }).err());
        let pid = (0..200).find_map(|_| {
            std::thread::sleep(Duration::from_millis(20));
            fs::read_to_string(&note).ok().filter(|p| !p.trim().is_empty())
        });
        let pid = pid.expect("it did not start (is enough memory free?)").trim().to_string();
        assert!(running(&pid) && e.healthy() == Ok(true));
        e.stop();
        std::thread::sleep(Duration::from_millis(400));
        assert!(!running(&pid), "the model is still running");
        assert!(t.join().unwrap().is_some());
        fs::remove_dir_all(d).unwrap();
    }
}
