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
    let mut ggufs: Vec<PathBuf> = fs::read_dir(folder).map(|d| d.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "gguf")).collect()).unwrap_or_default();
    ggufs.sort_by_key(|p| fs::metadata(p).map(|m| m.len()).unwrap_or(u64::MAX)); // the smallest fits most computers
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
        let mut c = Command::new(&f.server);
        c.arg("-m").arg(&f.model).arg("--mmproj").arg(&f.senses);
        c.args("-c 4096 -np 1 -ngl 99 -b 1024 -ub 1024 --cache-ram 0 --image-max-tokens 600 --no-webui --host 127.0.0.1 --port".split(' ')).arg(port.to_string());
        c.env("LLAMA_API_KEY", &key).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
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
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}
