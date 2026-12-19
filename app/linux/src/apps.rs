//! The installed programs, from their .desktop files.
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Clone, Debug, PartialEq)]
pub struct App {
    /// org.gnome.TextEditor
    pub id: String,
    pub name: String,
    exec: String,
    /// what its windows call themselves
    class: String,
    file: PathBuf,
}
fn read(file: &Path, id: String) -> Option<App> {
    let t = std::fs::read_to_string(file).ok()?;
    let main = t.split("\n[").next()?; // only the first part, not the extra actions
    let get = |k: &str| main.lines().find_map(|l| l.strip_prefix(k)?.trim_start().strip_prefix('=')).map(|v| v.trim().to_string());
    let on = |k: &str| get(k).is_some_and(|v| v == "true");
    if on("NoDisplay") || on("Hidden") || get("Type").is_some_and(|t| t != "Application") {
        return None;
    }
    Some(App { name: get("Name")?, exec: get("Exec").unwrap_or_default(), class: get("StartupWMClass").unwrap_or_default(), id, file: file.into() })
}
pub fn installed() -> Vec<App> {
    let home = std::env::var("HOME").unwrap_or_default();
    let mut dirs = vec![std::env::var("XDG_DATA_HOME").unwrap_or(format!("{home}/.local/share"))];
    dirs.extend(std::env::var("XDG_DATA_DIRS").unwrap_or("/usr/local/share:/usr/share".into()).split(':').map(String::from));
    dirs.extend([format!("{home}/.local/share/flatpak/exports/share"), "/var/lib/flatpak/exports/share".into(), "/var/lib/snapd/desktop".into()]);
    let (mut all, mut seen) = (vec![], HashSet::new());
    for d in dirs {
        let Ok(files) = std::fs::read_dir(Path::new(&d).join("applications")) else { continue };
        for f in files.flatten().map(|f| f.path()) {
            let Some(id) = f.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_suffix(".desktop")) else { continue };
            // the first one counts: the person's own files can replace or hide the system's
            if seen.insert(id.to_string()) {
                all.extend(read(&f, id.to_string()));
            }
        }
    }
    all.sort_by_key(|a| a.name.to_lowercase());
    all.retain(|a| a.id != "Swooplet");
    all
}
impl App {
    /// Does a running program that calls itself `name` belong to this?
    pub fn is(&self, name: &str) -> bool {
        let n = name.trim().to_lowercase();
        let program = self.exec.split_whitespace().next().and_then(|p| p.rsplit('/').next()).unwrap_or("").trim_matches('"').to_lowercase();
        let id = self.id.to_lowercase();
        !n.is_empty() && (n == self.name.to_lowercase() || n == id || n == self.class.to_lowercase() || n == program || id.rsplit('.').next() == Some(&n))
    }
    pub fn start(&self) -> Result<(), String> {
        self.run(false)
    }
    /// Starts it without taking the keyboard from the person, on desktops that listen to this.
    pub fn start_behind(&self) -> Result<(), String> {
        self.run(true)
    }
    fn run(&self, behind: bool) -> Result<(), String> {
        let quiet = |c: &mut Command| {
            let c = if behind { c.env("DESKTOP_STARTUP_ID", format!("swooplet-{}_TIME0", std::process::id())) } else { c };
            c.env("ACCESSIBILITY_ENABLED", "1").env("GNOME_ACCESSIBILITY", "1").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
        };
        // A browser must use the person's real profile/session, not any
        // separate XDG folder the app itself was given for its config.
        let quiet_browser = |c: &mut Command| {
            let c = c.env_remove("XDG_CONFIG_HOME").env_remove("XDG_DATA_HOME").env_remove("XDG_CACHE_HOME");
            let c = if behind { c.env("DESKTOP_STARTUP_ID", format!("swooplet-{}_TIME0", std::process::id())) } else { c };
            c.env("ACCESSIBILITY_ENABLED", "1").env("GNOME_ACCESSIBILITY", "1").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
        };
        // Chromium-based browsers only expose their page controls and tab
        // strip to AT-SPI when started with accessibility forced on. Without
        // this, a browser launched by Swooplet is a blank accessibility window.
        let lower = format!("{} {} {}", self.id, self.name, self.exec).to_lowercase();
        let chromium = ["chrome", "chromium", "brave", "vivaldi", "microsoft-edge"].iter().any(|b| lower.contains(b));
        if chromium {
            let parts = words(&self.exec);
            let (first, rest) = parts.split_first().ok_or(format!("{} does not open", self.name))?;
            let rest: Vec<String> = rest.iter().filter(|a| !a.starts_with('%')).cloned().collect();
            let mut cmd = Command::new(first);
            cmd.args(&rest).arg("--force-renderer-accessibility");
            let mut child = quiet_browser(&mut cmd).map_err(|e| format!("{} does not open: {e}", self.name))?;
            std::thread::spawn(move || child.wait());
            return Ok(());
        }
        let wait = quiet(Command::new("gio").arg("launch").arg(&self.file)).and_then(|mut c| c.wait());
        if wait.is_ok_and(|s| s.success()) {
            return Ok(());
        }
        let parts = words(&self.exec);
        let (first, rest) = parts.split_first().ok_or(format!("{} does not open", self.name))?;
        let mut child = quiet(Command::new(first).args(rest)).map_err(|e| format!("{} does not open: {e}", self.name))?;
        std::thread::spawn(move || child.wait());
        Ok(())
    }
}
/// Splits the Exec line and leaves out the places for files (%U).
fn words(exec: &str) -> Vec<String> {
    let (mut all, mut one, mut quoted, mut any) = (vec![], String::new(), false, false);
    let mut c = exec.chars();
    while let Some(x) = c.next() {
        match x {
            '"' => (quoted, any) = (!quoted, true),
            '\\' if quoted => one.extend(c.next()),
            '%' if !quoted => {
                if c.next() == Some('%') {
                    one.push('%');
                }
            }
            ' ' if !quoted => {
                if any || !one.is_empty() {
                    all.push(std::mem::take(&mut one));
                }
                any = false;
            }
            x => one.push(x),
        }
    }
    if any || !one.is_empty() {
        all.push(one);
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn files() {
        let f = std::env::temp_dir().join(format!("swooplet-{}.desktop", std::process::id()));
        std::fs::write(&f, "[Desktop Entry]\nType=Application\nName=Text Editor\nName[ar]=x\nExec=/usr/bin/gnome-text-editor %U\n\n[Desktop Action new]\nName=New Window\nNoDisplay=true\n").unwrap();
        let a = read(&f, "org.gnome.TextEditor".into()).unwrap();
        assert_eq!(a.name, "Text Editor");
        assert!(a.is("gnome-text-editor") && a.is("TextEditor") && a.is("org.gnome.TextEditor") && !a.is("") && !a.is("editor"));
        std::fs::remove_file(f).unwrap();
        assert_eq!(words("env A=1 \"/opt/My App/run\" --x=%f %U 100%%"), ["env", "A=1", "/opt/My App/run", "--x=", "100%"]);
    }
}
