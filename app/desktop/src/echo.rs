//! Linux echo cancellation: a PipeWire/PulseAudio virtual capture source so
//! Swooplet can keep listening while its own voice plays. When `pactl` or the
//! module is not available the microphone falls back to ducking.
use std::path::Path;
#[cfg(target_os = "linux")]
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

pub const SOURCE: &str = "swooplet_echo_cancel";
pub const SINK: &str = "swooplet_echo_cancel_sink";

static ACTIVE: AtomicBool = AtomicBool::new(false);

/// True when the echo-cancelled source and playback sink are ready to use.
pub fn active() -> bool {
    ACTIVE.load(SeqCst)
}

/// How Swooplet's own voice should be played so the echo canceller has a
/// reference. `None` means the default output device.
pub fn playback_sink() -> Option<&'static str> {
    active().then_some(SINK)
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::process::Command;
    use std::sync::{Mutex, OnceLock};
    use std::time::Duration;

    static READY: OnceLock<bool> = OnceLock::new();
    static LOCK: Mutex<()> = Mutex::new(());
    /// Module id only when this process loaded it; reused modules are left alone.
    static LOADED: Mutex<Option<String>> = Mutex::new(None);

    #[derive(Debug, PartialEq, Eq)]
    struct Module {
        id: String,
        name: String,
        args: String,
    }

    fn parse_modules(list: &str) -> Vec<Module> {
        list.lines()
            .filter_map(|line| {
                let mut parts = line.splitn(3, '\t');
                let id = parts.next()?.trim();
                let name = parts.next()?.trim();
                if id.is_empty() || name.is_empty() {
                    return None;
                }
                Some(Module { id: id.to_string(), name: name.to_string(), args: parts.next().unwrap_or("").trim().to_string() })
            })
            .collect()
    }

    fn is_ours(module: &Module) -> bool {
        module.name == "module-echo-cancel"
            && module.args.split_whitespace().any(|arg| {
                arg == format!("source_name={SOURCE}") || arg == format!("sink_name={SINK}")
            })
    }

    fn pactl(args: &[&str]) -> Result<String, String> {
        let out = Command::new("pactl").args(args).output().map_err(|e| format!("pactl: {e}"))?;
        if !out.status.success() {
            let why = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(if why.is_empty() { format!("pactl {} failed", args.join(" ")) } else { why });
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    fn list_names(kind: &str) -> Result<Vec<String>, String> {
        let list = pactl(&["list", "short", kind])?;
        Ok(list.lines().filter_map(|line| line.split('\t').nth(1).map(str::to_string)).collect())
    }

    fn names_present() -> Result<(bool, bool), String> {
        let sources = list_names("sources")?;
        let sinks = list_names("sinks")?;
        Ok((sources.iter().any(|name| name == SOURCE), sinks.iter().any(|name| name == SINK)))
    }

    fn wait_for_names(timeout: Duration) -> bool {
        let start = std::time::Instant::now();
        loop {
            if names_present().is_ok_and(|(source, sink)| source && sink) {
                return true;
            }
            if start.elapsed() >= timeout {
                return false;
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    }

    fn ensure_module() -> Result<(), String> {
        let modules = parse_modules(&pactl(&["list", "short", "modules"])?);
        let mut ours: Vec<Module> = modules.into_iter().filter(is_ours).collect();
        if !ours.is_empty() {
            // Keep one copy; clean up duplicates left by repeated starts.
            let keep = ours.remove(0);
            for extra in ours {
                let _ = pactl(&["unload-module", &extra.id]);
            }
            if wait_for_names(Duration::from_millis(300)) {
                return Ok(());
            }
            // The old module no longer provides both names: replace it below.
            let _ = pactl(&["unload-module", &keep.id]);
        }
        if names_present().is_ok_and(|(source, sink)| source && sink) {
            return Ok(());
        }
        let source_arg = format!("source_name={SOURCE}");
        let sink_arg = format!("sink_name={SINK}");
        let id = match pactl(&["load-module", "module-echo-cancel", &source_arg, &sink_arg, "aec_method=webrtc"]) {
            Ok(id) => id,
            Err(first) => match pactl(&["load-module", "module-echo-cancel", &source_arg, &sink_arg]) {
                Ok(id) => id,
                Err(second) => return Err(format!("could not load echo cancellation: {first}; {second}")),
            },
        };
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) {
            return Err(format!("pactl returned an odd module id: {id}"));
        }
        *LOADED.lock().unwrap_or_else(|e| e.into_inner()) = Some(id.clone());
        if !wait_for_names(Duration::from_millis(600)) {
            let _ = pactl(&["unload-module", &id]);
            LOADED.lock().unwrap_or_else(|e| e.into_inner()).take();
            return Err("echo-cancel source did not appear".into());
        }
        Ok(())
    }

    fn alsa_base() -> Option<PathBuf> {
        if let Some(value) = std::env::var_os("ALSA_CONFIG_PATH") {
            let raw = value.to_string_lossy();
            let first = raw.split(':').next().unwrap_or("").trim();
            let path = PathBuf::from(first);
            if path.is_file() && path.file_name().and_then(|n| n.to_str()) != Some("swooplet-asound.conf") {
                return Some(path);
            }
        }
        ["/usr/share/alsa/alsa.conf", "/etc/alsa/alsa.conf"].into_iter().map(PathBuf::from).find(|p| p.is_file())
    }

    fn alsa_config_text(base: &Path) -> String {
        format!(
            "# Generated by Swooplet: expose the echo-cancelled source to ALSA/cpal.\n<{}>\npcm.{} {{\n    type pulse\n    device \"{}\"\n    hint {{\n        show on\n        description \"Swooplet echo-cancelled microphone\"\n    }}\n}}\n",
            base.display(),
            SOURCE,
            SOURCE,
        )
    }

    fn setup(dir: &Path) -> Result<(), String> {
        let base = alsa_base().ok_or("no ALSA configuration found")?;
        ensure_module()?;
        let conf = dir.join("swooplet-asound.conf");
        let write = std::fs::create_dir_all(dir)
            .map_err(|e| e.to_string())
            .and_then(|()| std::fs::write(&conf, alsa_config_text(&base)).map_err(|e| e.to_string()));
        if let Err(e) = write {
            release();
            return Err(format!("could not write ALSA config: {e}"));
        }
        // ALSA reads this on first use; setup runs before any audio thread starts.
        // SAFETY: called once during single-threaded startup before cpal/ALSA use.
        unsafe { std::env::set_var("ALSA_CONFIG_PATH", &conf) };
        Ok(())
    }

    pub fn prepare(dir: &Path) -> bool {
        *READY.get_or_init(|| {
            let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
            match setup(dir) {
                Ok(()) => {
                    ACTIVE.store(true, SeqCst);
                    true
                }
                Err(e) => {
                    eprintln!("[echo] {e}; using microphone ducking");
                    false
                }
            }
        })
    }

    pub fn release() {
        if let Some(id) = LOADED.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = pactl(&["unload-module", &id]);
        }
        ACTIVE.store(false, SeqCst);
    }

    #[cfg(test)]
    pub(super) fn test_parse_modules() {
        let list = "1\tmodule-always-sink\t\n536870913\tmodule-echo-cancel\thelp\n42\tmodule-echo-cancel\tsource_name=swooplet_echo_cancel sink_name=swooplet_echo_cancel_sink aec_method=webrtc\n";
        let modules = parse_modules(list);
        assert_eq!(modules.len(), 3);
        assert!(!is_ours(&modules[1]), "a help/other echo-cancel module is not ours");
        assert!(is_ours(&modules[2]));
    }

    #[cfg(test)]
    pub(super) fn test_alsa_config() {
        let text = alsa_config_text(Path::new("/usr/share/alsa/alsa.conf"));
        assert!(text.contains("</usr/share/alsa/alsa.conf>"));
        assert!(text.contains("pcm.swooplet_echo_cancel"));
        assert!(text.contains("device \"swooplet_echo_cancel\""));
    }
}

#[cfg(not(target_os = "linux"))]
pub fn prepare(_dir: &Path) -> bool {
    false
}

#[cfg(not(target_os = "linux"))]
pub fn release() {}

#[cfg(target_os = "linux")]
pub fn prepare(dir: &Path) -> bool {
    linux::prepare(dir)
}

#[cfg(target_os = "linux")]
pub fn release() {
    linux::release()
}

#[cfg(test)]
mod tests {
    #[test]
    fn recognizes_our_echo_cancel_module() {
        #[cfg(target_os = "linux")]
        super::linux::test_parse_modules();
        #[cfg(target_os = "linux")]
        super::linux::test_alsa_config();
    }
}
