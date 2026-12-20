//! What the person chose. Saved as a small file; keys go only into the system's keychain.
use serde::{Deserialize, Serialize};
use std::path::Path;
use swooplet_brain::mind::{Mind, Provider, VENDORS};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// false: Swooplet's own model on this computer
    pub provider: bool,
    /// files of the model; empty: the ones in Swooplet's folder
    pub model: String,
    pub senses: String,
    pub engine: String,
    pub vendor: String,
    pub vendor_model: String,
    pub url: String,
    /// ask before deleting, sending, buying or publishing
    pub careful: bool,
    /// optional language tag for safety confirmations; empty: model default
    pub language: String,
    /// only show what would happen
    pub practice: bool,
    /// work beside the person: their mouse, keyboard and window in front are left alone
    pub background: bool,
    /// show Swooplet's own glass cursor where it acts (never your pointer)
    #[serde(default = "yes")]
    pub agent_cursor: bool,
    #[serde(default = "yes")]
    pub agent_cursor_ghost: bool,
    /// answer questions from the web; only the words of the question leave the computer
    pub web: bool,
    pub sounds: bool,
    /// listen as soon as the popup opens
    pub listen: bool,
    /// speak answers back with the local Kokoro voice (bf_emma)
    #[serde(default = "yes")]
    pub speak: bool,
    /// a phone that has scanned the code can send commands
    pub phone: bool,
    /// learn what apps and pages are in front, continuously in the
    /// background, until paused or switched off (screen text is filtered
    /// for secrets and sensitive windows; nothing is uploaded)
    #[serde(default = "yes")]
    pub mem_screen: bool,
    /// which display the phone is shown, by its place and size ("1920,0,2560,1440"); empty: the main one
    pub display: String,
    /// one-time migration done: the default display is the MAIN one.
    /// After this, a display the person picks is remembered as picked.
    #[serde(default)]
    pub display_main_migrated: bool,
    pub key: String,
    /// check for app/model/voice updates by itself and alert; installing
    /// always waits until the person taps or says Update
    pub update_auto: bool,
    /// "hourly" | "daily" | "weekly" | "manual"
    pub update_interval: String,
    /// "stable" | "beta"
    pub update_channel: String,
    /// optional open-source decision model for classification:
    /// "" (built-in own classifier) | "laya" | "julia" | "nanojev" | "openai"
    pub classifier: String,
    /// local server address for the chosen classifier
    pub classifier_url: String,
    /// model name (self-hosted OpenAI-compatible model; optional for Laya)
    pub classifier_model: String,
}
fn yes() -> bool { true }
impl Default for Settings {
    fn default() -> Self {
        let v = &VENDORS[0];
        Settings {
            provider: false,
            model: String::new(),
            senses: String::new(),
            engine: String::new(),
            vendor: v.id.into(),
            vendor_model: v.model.into(),
            url: v.url.into(),
            careful: true,
            language: String::new(),
            practice: false,
            background: false,
            agent_cursor: true,
            agent_cursor_ghost: true,
            web: true,
            sounds: true,
            listen: true,
            speak: true,
            phone: false,
            mem_screen: true,
            display: String::new(),
            display_main_migrated: false,
            key: if cfg!(target_os = "macos") { "Alt+Space" } else { "Ctrl+Alt+Space" }.into(),
            update_auto: true,
            update_interval: "daily".into(),
            update_channel: "stable".into(),
            classifier: String::new(),
            classifier_url: String::new(),
            classifier_model: String::new(),
        }
    }
}
impl Settings {
    pub fn load(file: &Path) -> Self {
        std::fs::read_to_string(file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }
    pub fn save(&self, file: &Path) -> Result<(), String> {
        let t = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        if let Some(d) = file.parent() {
            std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        // write beside it first, so that a crash never leaves half a file
        let new = file.with_extension("new");
        std::fs::write(&new, t).and_then(|_| std::fs::rename(&new, file)).map_err(|e| format!("The settings could not be saved: {e}"))
    }
    /// The chosen provider, if one is chosen and complete.
    pub fn mind(&self) -> Result<Mind, String> {
        let v = VENDORS.iter().find(|v| v.id == self.vendor).ok_or("Choose a provider in the settings")?;
        let key = load_key(&self.vendor);
        if v.needs_key && key.is_empty() {
            return Err(format!("{} needs a key. Add it in the settings", v.name));
        }
        let url = self.url.trim();
        let here = ["http://127.0.0.1", "http://localhost", "http://[::1]"].iter().any(|h| url.strip_prefix(h).is_some_and(|r| r.is_empty() || r.starts_with(':') || r.starts_with('/')));
        if !url.starts_with("https://") && !here {
            return Err("The address must start with https:// unless it is on this computer".into());
        }
        Ok(Mind::Provider(Provider::new(url, &key, &self.vendor_model)))
    }

    /// Optional open-source classification model chosen in Settings. The
    /// built-in own classifier always stays on; this one can only add
    /// caution when it spots risk. Keys come from the environment
    /// (`SWOOPLET_CLASSIFIER_KEY`), never from the plain settings file.
    pub fn classifier(&self) -> Option<std::sync::Arc<dyn swooplet_brain::decide::Decider + Send + Sync>> {
        use std::sync::Arc;
        use swooplet_brain::decide::{JuliaDecider, LayaDecider, NanoJevDecider, OpenModelDecider};
        let kind = self.classifier.trim().to_lowercase();
        let url = self.classifier_url.trim();
        if url.is_empty() {
            return None;
        }
        let key = std::env::var("SWOOPLET_CLASSIFIER_KEY").unwrap_or_default();
        match kind.as_str() {
            "laya" => {
                let mut d = LayaDecider::new(url, &self.classifier_model, &key);
                d.enabled = true;
                Some(Arc::new(d))
            }
            "julia" | "julia-1" => {
                let mut d = JuliaDecider::new(url, &key);
                d.enabled = true;
                Some(Arc::new(d))
            }
            "nanojev" | "nano-jev" => {
                let mut d = NanoJevDecider::new(url, &key);
                d.enabled = true;
                Some(Arc::new(d))
            }
            "openai" | "open-model" | "open" => {
                let mut d = OpenModelDecider::new(url, &self.classifier_model, &key);
                d.enabled = !self.classifier_model.trim().is_empty();
                Some(Arc::new(d))
            }
            _ => None,
        }
    }
}


/// The name that the key for web search is kept under.
pub const SEARCH: &str = "brave-search";
/// The secret that phones have scanned.
pub const PHONE: &str = "phone";
fn entry(vendor: &str) -> Result<keyring::Entry, String> {
    if ![SEARCH, PHONE].contains(&vendor) && !VENDORS.iter().any(|v| v.id == vendor) {
        return Err("Unknown provider".into());
    }
    keyring::Entry::new("Swooplet", vendor).map_err(|e| format!("The keychain is not reachable: {e}"))
}
pub fn load_key(vendor: &str) -> String {
    entry(vendor).ok().and_then(|e| e.get_password().ok()).unwrap_or_default()
}
/// An empty key removes the saved one.
pub fn save_key(vendor: &str, key: &str) -> Result<(), String> {
    let e = entry(vendor)?;
    if key.trim().is_empty() {
        return match e.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(format!("The key could not be removed: {e}")),
        };
    }
    e.set_password(key.trim()).map_err(|e| format!("The key could not be saved: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn saves_and_loads() {
        let f = std::env::temp_dir().join(format!("swooplet-test-{}/settings.json", std::process::id()));
        let s = Settings { practice: true, vendor: "ollama".into(), ..Default::default() };
        s.save(&f).unwrap();
        assert_eq!(Settings::load(&f), s);
        std::fs::write(&f, "{\"careful\": false}").unwrap();
        assert_eq!(Settings::load(&f), Settings { careful: false, ..Default::default() }, "old files keep working");
        std::fs::remove_dir_all(f.parent().unwrap()).unwrap();
    }
    #[test]
    fn keys_only_travel_safely() {
        let s = |url: &str| Settings { vendor: "openai-compatible".into(), url: url.into(), ..Default::default() }.mind().is_ok();
        assert!(s("http://127.0.0.1:8080/v1") && s("http://localhost/v1") && s("https://example.com/v1"));
        assert!(!s("http://example.com/v1") && !s("http://127.0.0.1.example.com/v1") && !s("ftp://x"));
    }
}
