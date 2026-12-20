//! The installed programs, from their .desktop files.
use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use swooplet_brain::apps::AppEntry;

/// Everything the desktop entry says about an installed application.
#[derive(Clone, Debug, PartialEq)]
pub struct App {
    /// Stable desktop file ID, for example `org.example.InventedApp`.
    pub id: String,
    /// Plain `Name` (or the first localized name when a plain one is absent).
    pub name: String,
    /// Plain name first, then every localized `Name[...]` variant.
    pub names: Vec<String>,
    /// Plain and localized `GenericName` values.
    pub generic_names: Vec<String>,
    /// Plain and localized `Comment` values.
    pub comments: Vec<String>,
    /// Plain and localized `Keywords` values, split into individual words.
    pub keywords: Vec<String>,
    /// `Categories` entries.
    pub categories: Vec<String>,
    /// Raw `MimeType` entries.
    pub mime_types: Vec<String>,
    /// MIME types plus URL schemes derived from `MimeType`/`Exec` metadata.
    pub handles: Vec<String>,
    /// `StartupWMClass`, if the entry names one.
    pub class: String,
    /// The raw `Exec` value.
    pub exec: String,
    /// Path to the `.desktop` file.
    pub file: PathBuf,
    /// `local`, `system`, `flatpak` or `snap`, from the discovery directory.
    pub source: String,
    /// `TryExec`, if present.
    pub try_exec: Option<String>,
    pub only_show_in: Vec<String>,
    pub not_show_in: Vec<String>,
}

/// A snapshot of installed apps that can refresh itself when a lookup misses.
#[derive(Clone, Debug, Default)]
pub struct Registry {
    apps: Vec<App>,
}

impl Registry {
    pub fn new(apps: Vec<App>) -> Self {
        Self { apps }
    }
    pub fn scan() -> Self {
        Self { apps: installed() }
    }
    pub fn apps(&self) -> &[App] {
        &self.apps
    }
    pub fn find(&self, query: &str) -> Option<&App> {
        let query = query.trim();
        if query.is_empty() {
            return None;
        }
        self.apps.iter().find(|a| a.is(query))
    }
    pub fn find_desktop_id(&self, id: &str) -> Option<&App> {
        let raw = id.trim().trim_matches(['"', '\'']);
        let want = raw.strip_suffix(".desktop").unwrap_or(raw).trim();
        if want.is_empty() {
            return None;
        }
        self.apps.iter().find(|a| {
            a.id.eq_ignore_ascii_case(want)
                || a.file.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                    n.eq_ignore_ascii_case(raw) || n.strip_suffix(".desktop").is_some_and(|s| s.eq_ignore_ascii_case(want))
                })
        })
    }
    /// Find an app by id/name/alias/class/exec basename; rescan once on a miss.
    pub fn resolve<F>(&mut self, query: &str, mut reload: F) -> Option<App>
    where
        F: FnMut() -> Vec<App>,
    {
        if let Some(found) = self.find(query) {
            return Some(found.clone());
        }
        self.apps = reload();
        self.find(query).cloned()
    }
    pub fn resolve_desktop_id<F>(&mut self, id: &str, mut reload: F) -> Option<App>
    where
        F: FnMut() -> Vec<App>,
    {
        if let Some(found) = self.find_desktop_id(id) {
            return Some(found.clone());
        }
        self.apps = reload();
        self.find_desktop_id(id).cloned()
    }
}

#[derive(Default)]
struct RawEntry {
    plain_name: Option<String>,
    localized_names: Vec<String>,
    plain_generic: Vec<String>,
    localized_generic: Vec<String>,
    plain_comments: Vec<String>,
    localized_comments: Vec<String>,
    plain_keywords: Vec<String>,
    localized_keywords: Vec<String>,
    plain_categories: Vec<String>,
    localized_categories: Vec<String>,
    plain_mime: Vec<String>,
    localized_mime: Vec<String>,
    exec: Option<String>,
    class: Option<String>,
    try_exec: Option<String>,
    only_show_in: Vec<String>,
    not_show_in: Vec<String>,
    hidden: bool,
    no_display: bool,
    kind: Option<String>,
}

enum ReadOutcome {
    App(App),
    Suppressed,
}

fn push_unique(list: &mut Vec<String>, value: String) {
    let value = value.trim().to_string();
    if !value.is_empty() && !list.iter().any(|v| v == &value) {
        list.push(value);
    }
}

fn push_unique_ci(list: &mut Vec<String>, value: String) {
    let value = value.trim().to_string();
    if !value.is_empty() && !list.iter().any(|v| v.eq_ignore_ascii_case(&value)) {
        list.push(value);
    }
}

/// Unescape the string escapes used by desktop entries.
fn unescape(raw: &str) -> String {
    let mut out = String::new();
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(';') => out.push(';'),
            Some(',') => out.push(','),
            Some(other) => {
                // Preserve quoting escapes for the Exec tokenizer.
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// Split a semicolon-separated list, honoring escaped semicolons.
fn split_list(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut escaped = false;
    for c in raw.chars() {
        if escaped {
            match c {
                's' => cur.push(' '),
                'n' => cur.push('\n'),
                't' => cur.push('\t'),
                'r' => cur.push('\r'),
                '\\' => cur.push('\\'),
                ';' => cur.push(';'),
                ',' => cur.push(','),
                other => {
                    cur.push('\\');
                    cur.push(other);
                }
            }
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == ';' {
            let item = cur.trim().to_string();
            if !item.is_empty() {
                out.push(item);
            }
            cur.clear();
        } else {
            cur.push(c);
        }
    }
    if escaped {
        cur.push('\\');
    }
    let item = cur.trim().to_string();
    if !item.is_empty() {
        out.push(item);
    }
    out
}

fn split_localized_key(key: &str) -> (&str, bool) {
    if let Some(open) = key.rfind('[') {
        if key.ends_with(']') && open + 1 < key.len() {
            return (key[..open].trim_end(), true);
        }
    }
    (key, false)
}

fn plain_first(plain: Vec<String>, localized: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for value in plain.into_iter().chain(localized) {
        push_unique(&mut out, value);
    }
    out
}

pub fn url_scheme(value: &str) -> Option<String> {
    let value = value.trim().trim_matches(['"', '\'']);
    let (scheme, _rest) = value.split_once(':')?;
    let mut chars = scheme.chars();
    let first = chars.next()?;
    if !first.is_ascii_alphabetic() || !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')) {
        return None;
    }
    Some(scheme.to_ascii_lowercase())
}

fn derive_handles(mime_types: &[String], exec: &str) -> Vec<String> {
    let mut handles = Vec::new();
    for mime in mime_types {
        push_unique(&mut handles, mime.clone());
        if let Some(scheme) = mime.strip_prefix("x-scheme-handler/") {
            push_unique_ci(&mut handles, scheme.to_ascii_lowercase());
        }
    }
    for token in words(exec) {
        if let Some(scheme) = url_scheme(&token) {
            push_unique_ci(&mut handles, scheme);
        }
    }
    handles
}

fn parse_desktop(text: &str) -> Result<ReadOutcome, ()> {
    let mut raw = RawEntry::default();
    let mut in_main = false;
    let mut seen_main = false;
    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            let group = &trimmed[1..trimmed.len() - 1];
            if group == "Desktop Entry" {
                if seen_main {
                    break;
                }
                seen_main = true;
                in_main = true;
            } else {
                if in_main {
                    // Only the first [Desktop Entry] group, never [Desktop Action ...].
                    break;
                }
                in_main = false;
            }
            continue;
        }
        if !in_main {
            continue;
        }
        let Some((key_raw, value_raw)) = trimmed.split_once('=') else {
            continue;
        };
        let key = key_raw.trim();
        let (base, localized) = split_localized_key(key);
        let value = value_raw.trim();
        match base {
            "Name" => {
                let v = unescape(value);
                if localized {
                    push_unique(&mut raw.localized_names, v);
                } else if raw.plain_name.is_none() {
                    let v = v.trim().to_string();
                    if !v.is_empty() {
                        raw.plain_name = Some(v);
                    }
                }
            }
            "GenericName" => {
                let v = unescape(value);
                if localized {
                    push_unique(&mut raw.localized_generic, v);
                } else {
                    push_unique(&mut raw.plain_generic, v);
                }
            }
            "Comment" => {
                let v = unescape(value);
                if localized {
                    push_unique(&mut raw.localized_comments, v);
                } else {
                    push_unique(&mut raw.plain_comments, v);
                }
            }
            "Keywords" => {
                let values = split_list(value);
                let target = if localized { &mut raw.localized_keywords } else { &mut raw.plain_keywords };
                for v in values {
                    push_unique(target, v);
                }
            }
            "Categories" => {
                let values = split_list(value);
                let target = if localized { &mut raw.localized_categories } else { &mut raw.plain_categories };
                for v in values {
                    push_unique(target, v);
                }
            }
            "MimeType" => {
                let values = split_list(value);
                let target = if localized { &mut raw.localized_mime } else { &mut raw.plain_mime };
                for v in values {
                    push_unique(target, v);
                }
            }
            "OnlyShowIn" => {
                if !localized {
                    for v in split_list(value) {
                        push_unique_ci(&mut raw.only_show_in, v);
                    }
                }
            }
            "NotShowIn" => {
                if !localized {
                    for v in split_list(value) {
                        push_unique_ci(&mut raw.not_show_in, v);
                    }
                }
            }
            "Exec" => {
                if !localized && raw.exec.is_none() {
                    raw.exec = Some(unescape(value));
                }
            }
            "StartupWMClass" => {
                if !localized && raw.class.is_none() {
                    raw.class = Some(unescape(value).trim().to_string());
                }
            }
            "TryExec" => {
                if !localized && raw.try_exec.is_none() {
                    let v = unescape(value).trim().to_string();
                    if !v.is_empty() {
                        raw.try_exec = Some(v);
                    }
                }
            }
            "NoDisplay" => {
                if !localized && value.eq_ignore_ascii_case("true") {
                    raw.no_display = true;
                }
            }
            "Hidden" => {
                if !localized && value.eq_ignore_ascii_case("true") {
                    raw.hidden = true;
                }
            }
            "Type" => {
                if !localized && raw.kind.is_none() {
                    raw.kind = Some(unescape(value).trim().to_string());
                }
            }
            _ => {}
        }
    }
    if !seen_main {
        return Err(());
    }
    let suppressed = raw.hidden || raw.no_display || raw.kind.as_deref().is_some_and(|t| t != "Application");
    if suppressed {
        return Ok(ReadOutcome::Suppressed);
    }
    let names = {
        let mut names = Vec::new();
        if let Some(plain) = raw.plain_name.clone() {
            push_unique(&mut names, plain);
        }
        for name in raw.localized_names {
            push_unique(&mut names, name);
        }
        names
    };
    let Some(name) = names.first().cloned() else {
        return Err(());
    };
    let generic_names = plain_first(raw.plain_generic, raw.localized_generic);
    let comments = plain_first(raw.plain_comments, raw.localized_comments);
    let keywords = plain_first(raw.plain_keywords, raw.localized_keywords);
    let categories = plain_first(raw.plain_categories, raw.localized_categories);
    let mime_types = plain_first(raw.plain_mime, raw.localized_mime);
    let exec = raw.exec.unwrap_or_default();
    let handles = derive_handles(&mime_types, &exec);
    Ok(ReadOutcome::App(App {
        id: String::new(), // filled by the caller
        name,
        names,
        generic_names,
        comments,
        keywords,
        categories,
        mime_types,
        handles,
        class: raw.class.unwrap_or_default(),
        exec,
        file: PathBuf::new(),
        source: String::new(),
        try_exec: raw.try_exec,
        only_show_in: raw.only_show_in,
        not_show_in: raw.not_show_in,
    }))
}

fn read(file: &Path, id: String, source: &str) -> Result<ReadOutcome, ()> {
    let text = std::fs::read_to_string(file).map_err(|_| ())?;
    match parse_desktop(&text)? {
        ReadOutcome::Suppressed => Ok(ReadOutcome::Suppressed),
        ReadOutcome::App(mut app) => {
            app.id = id;
            app.file = file.to_path_buf();
            app.source = source.to_string();
            Ok(ReadOutcome::App(app))
        }
    }
}

fn walk_desktop(base: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() {
            walk_desktop(base, &path, out);
            continue;
        }
        if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
            continue;
        }
        if !path.is_file() {
            continue;
        }
        let Ok(rel) = path.strip_prefix(base) else { continue };
        let id = rel.to_string_lossy().trim_end_matches(".desktop").replace('/', "-");
        if !id.is_empty() {
            out.push((id, path));
        }
    }
}

fn desktop_files(root: &Path) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    walk_desktop(root, root, &mut out);
    out.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    out
}

fn source_for(path: &Path, home: &Path, given: &'static str) -> &'static str {
    if given != "system" {
        return given;
    }
    let text = path.to_string_lossy().to_ascii_lowercase();
    if text.contains("flatpak") {
        "flatpak"
    } else if text.contains("/snapd/") || text.contains("/snap/") {
        "snap"
    } else if path.starts_with(home.join(".local")) {
        "local"
    } else {
        "system"
    }
}

/// Cheap revision of the application directories' metadata, used to notice
/// installs/removals without rescanning every desktop file on every screen read.
pub(crate) fn discovery_stamp() -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for (dir, _) in discovery_dirs() {
        for path in [dir.join("applications"), dir] {
            let Ok(meta) = std::fs::metadata(&path) else { continue };
            path.hash(&mut hasher);
            meta.len().hash(&mut hasher);
            if let Ok(modified) = meta.modified() {
                if let Ok(since) = modified.duration_since(std::time::UNIX_EPOCH) {
                    since.as_nanos().hash(&mut hasher);
                }
            }
        }
    }
    hasher.finish()
}

fn discovery_dirs() -> Vec<(PathBuf, &'static str)> {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local/share"));
    let mut dirs: Vec<(PathBuf, &'static str)> = vec![(data_home, "local")];
    let data_dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    for part in data_dirs.split(':').filter(|p| !p.is_empty()) {
        let path = PathBuf::from(part);
        let label = source_for(&path, &home, "system");
        dirs.push((path, label));
    }
    dirs.push((home.join(".local/share/flatpak/exports/share"), "flatpak"));
    dirs.push((PathBuf::from("/var/lib/flatpak/exports/share"), "flatpak"));
    dirs.push((PathBuf::from("/var/lib/snapd/desktop"), "snap"));
    let mut seen = HashSet::new();
    dirs.retain(|(path, _)| seen.insert(path.clone()));
    dirs
}

fn current_desktops() -> Vec<String> {
    let mut desktops = Vec::new();
    for key in ["XDG_CURRENT_DESKTOP", "XDG_SESSION_DESKTOP", "DESKTOP_SESSION"] {
        let Ok(value) = std::env::var(key) else { continue };
        for part in value.split(':') {
            let part = part.trim();
            if !part.is_empty() && !desktops.iter().any(|d: &String| d.eq_ignore_ascii_case(part)) {
                desktops.push(part.to_string());
            }
        }
    }
    desktops
}

#[cfg(unix)]
fn executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata().map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false)
}

#[cfg(not(unix))]
fn executable_file(path: &Path) -> bool {
    path.metadata().map(|m| m.is_file()).unwrap_or(false)
}

fn try_exec_exists(program: &str) -> bool {
    let program = program.trim();
    if program.is_empty() {
        return false;
    }
    if program.contains('/') {
        return executable_file(Path::new(program));
    }
    std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|dir| executable_file(&dir.join(program))))
}

fn visible(app: &App, desktops: &[String]) -> bool {
    if !app.only_show_in.is_empty() && !app.only_show_in.iter().any(|d| desktops.iter().any(|c| c.eq_ignore_ascii_case(d))) {
        return false;
    }
    if app.not_show_in.iter().any(|d| desktops.iter().any(|c| c.eq_ignore_ascii_case(d))) {
        return false;
    }
    if app.try_exec.as_deref().is_some_and(|t| !try_exec_exists(t)) {
        return false;
    }
    true
}

fn installed_from(dirs: &[(PathBuf, &'static str)], desktops: &[String]) -> Vec<App> {
    let mut all = Vec::new();
    let mut claimed: HashSet<String> = HashSet::new();
    for (dir, source) in dirs {
        let root = dir.join("applications");
        for (id, file) in desktop_files(&root) {
            if claimed.contains(&id) {
                continue;
            }
            match read(&file, id.clone(), source) {
                Ok(ReadOutcome::Suppressed) => {
                    // A valid higher-priority entry that hides itself shadows lower copies.
                    claimed.insert(id);
                }
                Ok(ReadOutcome::App(app)) => {
                    claimed.insert(id);
                    if visible(&app, desktops) {
                        all.push(app);
                    }
                }
                Err(()) => {
                    // An unreadable or malformed entry does not shadow a valid lower copy.
                }
            }
        }
    }
    all.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.id.cmp(&b.id)));
    all
}

pub fn installed() -> Vec<App> {
    installed_from(&discovery_dirs(), &current_desktops())
}

fn normalize_space(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

fn alnum_key(value: &str) -> String {
    value.chars().filter(|c| c.is_alphanumeric()).flat_map(|c| c.to_lowercase()).collect()
}

fn matches_key(key: &str, query: &str) -> bool {
    let query = normalize_space(query);
    if query.is_empty() {
        return false;
    }
    let query = query.strip_suffix(".desktop").unwrap_or(&query).trim();
    let query_alnum = alnum_key(query);
    let key = normalize_space(key);
    if key.is_empty() {
        return false;
    }
    let key = key.strip_suffix(".desktop").unwrap_or(&key).trim();
    if key == query {
        return true;
    }
    if !query_alnum.is_empty() && alnum_key(key) == query_alnum {
        return true;
    }
    false
}

fn exec_basenames(exec: &str) -> Vec<String> {
    let mut names = Vec::new();
    for token in words(exec) {
        if token.is_empty() || token.starts_with('-') {
            continue;
        }
        if token.contains('/') {
            if let Some(base) = token.rsplit('/').next().filter(|b| !b.is_empty()) {
                push_unique_ci(&mut names, base.to_string());
            }
        } else if !token.contains('=') {
            push_unique_ci(&mut names, token);
        }
    }
    names
}

impl App {
    /// All names/identities this app can be recognized by: stable id, display
    /// and generic/localized names, startup class and executable basename.
    pub fn identity_keys(&self) -> Vec<String> {
        let mut keys = Vec::new();
        push_unique_ci(&mut keys, self.id.clone());
        if let Some(tail) = self.id.rsplit('.').next() {
            push_unique_ci(&mut keys, tail.to_string());
        }
        for name in self.names.iter().chain(&self.generic_names) {
            push_unique_ci(&mut keys, name.clone());
        }
        if !self.class.trim().is_empty() {
            push_unique_ci(&mut keys, self.class.clone());
        }
        for base in exec_basenames(&self.exec) {
            push_unique_ci(&mut keys, base);
        }
        keys
    }

    /// Does a running/window/AX name refer to this application?
    pub fn is(&self, name: &str) -> bool {
        if name.trim().is_empty() {
            return false;
        }
        self.identity_keys().iter().any(|key| matches_key(key, name))
    }

    pub fn matches_desktop_id(&self, id: &str) -> bool {
        let raw = id.trim().trim_matches(['"', '\'']);
        let want = raw.strip_suffix(".desktop").unwrap_or(raw);
        if want.is_empty() {
            return false;
        }
        self.id.eq_ignore_ascii_case(want)
            || self.file.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                n.eq_ignore_ascii_case(raw) || n.strip_suffix(".desktop").is_some_and(|s| s.eq_ignore_ascii_case(want))
            })
    }

    pub fn startup_wm_class(&self) -> &str {
        &self.class
    }

    pub fn desktop_id(&self) -> &str {
        &self.id
    }

    pub fn path(&self) -> &Path {
        &self.file
    }

    pub fn description(&self) -> &str {
        self.comments.first().map(String::as_str).unwrap_or("")
    }

    pub fn launch(&self) -> String {
        self.file.to_string_lossy().into_owned()
    }

    /// Stable conversion to the shared brain registry contract.
    pub fn entry(&self) -> AppEntry {
        let mut names = self.names.clone();
        for generic in &self.generic_names {
            let exists = names.iter().any(|n| n.eq_ignore_ascii_case(generic));
            if !exists {
                names.push(generic.clone());
            }
        }
        AppEntry {
            id: self.id.clone(),
            names,
            description: self.description().to_string(),
            keywords: self.keywords.clone(),
            categories: self.categories.clone(),
            handles: self.handles.clone(),
            launch: self.launch(),
            source: self.source.clone(),
            running: false,
            windows: 0,
        }
    }

    pub fn to_entry(&self) -> AppEntry {
        self.entry()
    }

    pub fn app_entry(&self) -> AppEntry {
        self.entry()
    }

    pub fn start(&self) -> Result<(), String> {
        self.run(false, &[])
    }

    /// Starts it without taking the keyboard from the person, on desktops that listen to this.
    pub fn start_behind(&self) -> Result<(), String> {
        self.run(true, &[])
    }

    pub fn start_in(&self, own_dirs: &[PathBuf]) -> Result<(), String> {
        self.run(false, own_dirs)
    }

    pub fn start_behind_in(&self, own_dirs: &[PathBuf]) -> Result<(), String> {
        self.run(true, own_dirs)
    }

    fn run(&self, behind: bool, own_dirs: &[PathBuf]) -> Result<(), String> {
        let gio_error = match self.gio_launch(behind, own_dirs) {
            Ok(()) => return Ok(()),
            Err(err) => err,
        };
        let parts = words(&self.exec);
        let (first, rest) = parts.split_first().ok_or_else(|| format!("{} does not open: {gio_error}; the desktop entry has no Exec line", self.name))?;
        if first.trim().is_empty() {
            return Err(format!("{} does not open: {gio_error}; the desktop entry has no executable", self.name));
        }
        let mut command = child_command(first, behind, own_dirs);
        command.args(rest);
        let mut child = command.spawn().map_err(|e| format!("{} does not open: {e} (gio launch: {gio_error})", self.name))?;
        // Catch an immediate exit with an error status without waiting for GUI apps.
        std::thread::sleep(std::time::Duration::from_millis(60));
        if let Ok(Some(status)) = child.try_wait() {
            if !status.success() {
                return Err(format!("{} does not open: {status} (gio launch: {gio_error})", self.name));
            }
            return Ok(());
        }
        std::thread::spawn(move || child.wait());
        Ok(())
    }

    fn gio_launch(&self, behind: bool, own_dirs: &[PathBuf]) -> Result<(), String> {
        let mut command = child_command("gio", behind, own_dirs);
        command.arg("launch").arg(&self.file);
        let status = command.status().map_err(|e| format!("gio launch: {e}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("gio launch: {status}"))
        }
    }
}

impl From<&App> for AppEntry {
    fn from(app: &App) -> Self {
        app.entry()
    }
}

impl From<App> for AppEntry {
    fn from(app: App) -> Self {
        app.entry()
    }
}

fn is_profile_xdg(key: &str) -> bool {
    matches!(key, "XDG_CONFIG_HOME" | "XDG_DATA_HOME" | "XDG_CACHE_HOME" | "XDG_STATE_HOME")
}

fn value_is_isolated(value: &OsStr, own_dirs: &[PathBuf]) -> bool {
    let path = Path::new(value);
    if path.as_os_str().is_empty() {
        return false;
    }
    if own_dirs.iter().any(|dir| path == dir || path.starts_with(dir) || dir.starts_with(path)) {
        return true;
    }
    let temp = std::env::temp_dir();
    own_dirs.iter().any(|dir| dir.starts_with(&temp)) && path.starts_with(&temp)
}

/// Should this variable be passed on to a child program such as an opened app?
pub fn keep_env_var(key: &OsStr, value: &OsStr, own_dirs: &[PathBuf]) -> bool {
    let key = key.to_string_lossy();
    if key == "SWOOPLET" || key.starts_with("SWOOPLET_") {
        return false;
    }
    if is_profile_xdg(&key) && value_is_isolated(value, own_dirs) {
        return false;
    }
    true
}

/// Filter an environment so Swooplet's own variables/folders are not inherited.
pub fn sanitize_env<I>(vars: I, own_dirs: &[PathBuf]) -> Vec<(OsString, OsString)>
where
    I: IntoIterator<Item = (OsString, OsString)>,
{
    vars.into_iter().filter(|(key, value)| keep_env_var(key, value, own_dirs)).collect()
}

fn apply_sanitized_env(command: &mut Command, own_dirs: &[PathBuf]) {
    for (key, value) in std::env::vars_os() {
        if !keep_env_var(&key, &value, own_dirs) {
            command.env_remove(&key);
        }
    }
}

/// A system helper command with Swooplet's isolating environment removed.
pub(crate) fn sanitized_command(program: &str, own_dirs: &[PathBuf]) -> Command {
    let mut command = Command::new(program);
    apply_sanitized_env(&mut command, own_dirs);
    command
}

fn child_command(program: &str, behind: bool, own_dirs: &[PathBuf]) -> Command {
    let mut command = sanitized_command(program, own_dirs);
    command.env("ACCESSIBILITY_ENABLED", "1").env("GNOME_ACCESSIBILITY", "1");
    if behind {
        command.env("DESKTOP_STARTUP_ID", format!("swooplet-{}_TIME0", std::process::id()));
    }
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    command
}

/// Splits the Exec line, leaving out field codes (%U, %f, ...).
fn words(exec: &str) -> Vec<String> {
    let (mut all, mut one, mut quoted, mut any) = (vec![], String::new(), false, false);
    let mut chars = exec.chars();
    while let Some(x) = chars.next() {
        match x {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            '\\' if quoted => {
                if let Some(c) = chars.next() {
                    one.push(c);
                    any = true;
                }
            }
            '%' if !quoted => {
                match chars.next() {
                    Some('%') => {
                        one.push('%');
                        any = true;
                    }
                    Some('f' | 'F' | 'u' | 'U' | 'i' | 'c' | 'k' | 'd' | 'D' | 'n' | 'N' | 'v' | 'm') => {}
                    Some(_) | None => {}
                }
            }
            x if x.is_whitespace() && !quoted => {
                if any || !one.is_empty() {
                    all.push(std::mem::take(&mut one));
                }
                any = false;
            }
            x => {
                one.push(x);
                any = true;
            }
        }
    }
    if any || !one.is_empty() {
        all.push(one);
    }
    all
}

fn strip_desktop_suffix(value: &str) -> String {
    let value = value.trim().trim_matches(['"', '\'']);
    value.strip_suffix(".desktop").unwrap_or(value).trim().to_string()
}

fn first_desktop_token(text: &str) -> Option<String> {
    for token in text.split(|c: char| c.is_whitespace() || matches!(c, ';' | ',' | ':' | '(' | ')' | '"' | '\'')) {
        let token = token.trim();
        if token.len() > ".desktop".len() && token.ends_with(".desktop") {
            let id = strip_desktop_suffix(token);
            if !id.is_empty() {
                return Some(id);
            }
        }
    }
    None
}

fn mimeapps_lookup_text(text: &str, mime: &str) -> (Option<String>, Option<String>) {
    let mut section = String::new();
    let mut default = None;
    let mut added = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_string();
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        if !key.trim().eq_ignore_ascii_case(mime) {
            continue;
        }
        if section.eq_ignore_ascii_case("Default Applications") {
            if default.is_none() {
                default = first_desktop_token(value);
            }
        } else if section.eq_ignore_ascii_case("Added Associations") {
            if added.is_none() {
                added = first_desktop_token(value);
            }
        }
    }
    (default, added)
}

fn env_paths(key: &str, default: &str) -> Vec<PathBuf> {
    let value = std::env::var(key).unwrap_or_else(|_| default.to_string());
    value.split(':').filter(|p| !p.is_empty()).map(PathBuf::from).collect()
}

fn mimeapps_files() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let config_home = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local/share"));
    let config_dirs = env_paths("XDG_CONFIG_DIRS", "/etc/xdg");
    let data_dirs = env_paths("XDG_DATA_DIRS", "/usr/local/share:/usr/share");
    let mut files = vec![config_home.join("mimeapps.list")];
    for dir in config_dirs {
        files.push(dir.join("mimeapps.list"));
    }
    files.push(data_home.join("applications/mimeapps.list"));
    files.push(data_home.join("applications/defaults.list"));
    for dir in data_dirs {
        files.push(dir.join("applications/mimeapps.list"));
        files.push(dir.join("applications/defaults.list"));
    }
    files
}

fn desktop_id_from_mimeapps(mime: &str) -> Option<String> {
    let mut added = None;
    for file in mimeapps_files() {
        let Ok(text) = std::fs::read_to_string(&file) else { continue };
        let (default, assoc) = mimeapps_lookup_text(&text, mime);
        if default.is_some() {
            return default;
        }
        if added.is_none() {
            added = assoc;
        }
    }
    added
}

/// Generic default-handler lookup via mimeapps.list and the system xdg/gio helpers.
pub(crate) fn default_desktop_id(scheme: &str, own_dirs: &[PathBuf]) -> Option<String> {
    let raw = scheme.trim().trim_matches(['"', '\'']);
    if raw.is_empty() {
        return None;
    }
    let scheme = raw.strip_prefix("x-scheme-handler/").unwrap_or(raw).to_ascii_lowercase();
    if scheme.is_empty() {
        return None;
    }
    let mime = format!("x-scheme-handler/{scheme}");
    if let Some(id) = desktop_id_from_mimeapps(&mime) {
        return Some(id);
    }
    let run = |program: &str, args: &[&str]| -> Option<String> {
        let mut command = sanitized_command(program, own_dirs);
        command.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
        let out = command.output().ok()?;
        if !out.status.success() {
            return None;
        }
        first_desktop_token(&String::from_utf8_lossy(&out.stdout))
    };
    if let Some(id) = run("xdg-mime", &["query", "default", &mime]) {
        return Some(id);
    }
    if let Some(id) = run("gio", &["mime", &mime]) {
        return Some(id);
    }
    if let Some(id) = run("xdg-settings", &["get", "default-url-scheme-handler", &scheme]) {
        return Some(id);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(1);

    struct TempTree(PathBuf);
    impl TempTree {
        fn new(label: &str) -> Self {
            let path = std::env::temp_dir().join(format!("swooplet-apps-test-{}-{}-{label}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        fn write(&self, rel: &str, text: &str) -> PathBuf {
            let path = self.0.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            path
        }
        fn path(&self) -> PathBuf {
            self.0.clone()
        }
    }
    impl Drop for TempTree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn scan_one(tree: &TempTree, source: &'static str) -> Vec<App> {
        installed_from(&[(tree.path(), source)], &[])
    }

    #[test]
    fn files_metadata_localization_and_first_section() {
        let tree = TempTree::new("metadata");
        let fixture = tree.write(
            "applications/org.invented.aurora.desktop",
            "# invented fixture\n\
             [Desktop Entry]\n\
             Type=Application\n\
             Name=Aurora Ledger\n\
             Name[ar]=أورورا دفتر\n\
             Name[tr]=Aurora Defteri\n\
             GenericName=Bookkeeping\n\
             GenericName[tr]=Muhasebe\n\
             Comment=Track\\sinvented accounts\n\
             Comment[ar]=تتبع الحسابات\n\
             Keywords=ledger;accounts\\;notes;finance;\n\
             Keywords[ar]=دفتر;حسابات;\n\
             Categories=Office;Finance;\n\
             MimeType=application/x-aurora-ledger;x-scheme-handler/aurora;\n\
             Exec=/opt/aurora/bin/aurora-ledger --open %U\n\
             StartupWMClass=aurora-ledger\n\
             \n\
             [Desktop Action New]\n\
             Name=Wrong Action Name\n\
             Keywords=wrong;\n\
             NoDisplay=true\n",
        );
        let apps = scan_one(&tree, "local");
        assert_eq!(apps.len(), 1);
        let a = &apps[0];
        assert_eq!(a.id, "org.invented.aurora");
        assert_eq!(a.name, "Aurora Ledger");
        assert_eq!(a.names, vec!["Aurora Ledger", "أورورا دفتر", "Aurora Defteri"]);
        assert!(a.generic_names.contains(&"Bookkeeping".to_string()) && a.generic_names.contains(&"Muhasebe".to_string()));
        assert_eq!(a.comments[0], "Track invented accounts");
        assert!(a.comments.contains(&"تتبع الحسابات".to_string()));
        assert!(a.keywords.contains(&"ledger".to_string()));
        assert!(a.keywords.contains(&"accounts;notes".to_string()), "{:?}", a.keywords);
        assert!(a.keywords.contains(&"حسابات".to_string()));
        assert!(!a.keywords.contains(&"wrong".to_string()));
        assert_eq!(a.categories, vec!["Office", "Finance"]);
        assert_eq!(a.mime_types, vec!["application/x-aurora-ledger", "x-scheme-handler/aurora"]);
        assert!(a.handles.contains(&"application/x-aurora-ledger".to_string()));
        assert!(a.handles.contains(&"aurora".to_string()));
        assert_eq!(a.class, "aurora-ledger");
        assert_eq!(a.exec, "/opt/aurora/bin/aurora-ledger --open %U");
        assert_eq!(a.source, "local");
        assert_eq!(a.file, fixture);
        let entry = a.entry();
        assert_eq!(entry.id, a.id);
        assert_eq!(entry.names[0], "Aurora Ledger");
        assert!(entry.names.contains(&"أورورا دفتر".to_string()));
        assert!(entry.names.contains(&"Aurora Defteri".to_string()));
        assert_eq!(entry.description, "Track invented accounts");
        assert_eq!(entry.launch, fixture.to_string_lossy());
        assert_eq!(entry.source, "local");
        assert!(!entry.running && entry.windows == 0);
        assert_eq!(AppEntry::from(a), entry);
        assert!(a.is("org.invented.aurora") && a.is("aurora"));
    }

    #[test]
    fn overriding_hiding_invalid_shadow_and_duplicates() {
        let tree = TempTree::new("overrides");
        // System copy is overridden by a valid local copy.
        tree.write("system/applications/org.invented.ledger.desktop", "[Desktop Entry]\nType=Application\nName=System Ledger\nExec=/usr/bin/system-ledger\n");
        tree.write("local/applications/org.invented.ledger.desktop", "[Desktop Entry]\nType=Application\nName=Local Ledger\nExec=/usr/bin/local-ledger\n");
        // A hidden local entry suppresses the lower system entry.
        tree.write("system/applications/org.invented.hidden.desktop", "[Desktop Entry]\nType=Application\nName=System Hidden\nExec=/usr/bin/system-hidden\n");
        tree.write("local/applications/org.invented.hidden.desktop", "[Desktop Entry]\nHidden=true\n");
        // NoDisplay also shadows lower entries.
        tree.write("system/applications/org.invented.nodisplay.desktop", "[Desktop Entry]\nType=Application\nName=System NoDisplay\nExec=/usr/bin/system-nodisplay\n");
        tree.write("local/applications/org.invented.nodisplay.desktop", "[Desktop Entry]\nType=Application\nName=Local NoDisplay\nNoDisplay=true\nExec=/usr/bin/local-nodisplay\n");
        // Malformed local entry must not block a valid lower system entry.
        tree.write("system/applications/org.invented.recovered.desktop", "[Desktop Entry]\nType=Application\nName=Recovered Ledger\nExec=/usr/bin/recovered-ledger\n");
        tree.write("local/applications/org.invented.recovered.desktop", "this is not a desktop entry\n");
        // No Desktop Entry section at all is invalid too.
        tree.write("local/applications/org.invented.nosection.desktop", "Name=Broken\n[Something Else]\nName=Wrong\n");
        tree.write("system/applications/org.invented.nosection.desktop", "[Desktop Entry]\nType=Application\nName=Lower With Section\nExec=/usr/bin/lower-section\n");
        // Duplicate same display name from different sources/ids stay distinct.
        tree.write("system/applications/org.invented.notes.system.desktop", "[Desktop Entry]\nType=Application\nName=Invented Notes\nExec=/usr/bin/notes-system\n");
        tree.write("flatpak/applications/org.invented.notes.flatpak.desktop", "[Desktop Entry]\nType=Application\nName=Invented Notes\nExec=/usr/bin/notes-flatpak\n");
        tree.write("local/applications/org.invented.notes.local.desktop", "[Desktop Entry]\nType=Application\nName=Invented Notes\nExec=/usr/bin/notes-local\n");

        let dirs = vec![
            (tree.path().join("local"), "local"),
            (tree.path().join("system"), "system"),
            (tree.path().join("flatpak"), "flatpak"),
        ];
        let apps = installed_from(&dirs, &[]);
        let find = |id: &str| apps.iter().find(|a| a.id == id);
        let ledger = find("org.invented.ledger").unwrap();
        assert_eq!(ledger.name, "Local Ledger");
        assert_eq!(ledger.source, "local");
        assert!(find("org.invented.hidden").is_none());
        assert!(find("org.invented.nodisplay").is_none());
        assert_eq!(find("org.invented.recovered").unwrap().name, "Recovered Ledger");
        assert_eq!(find("org.invented.nosection").unwrap().name, "Lower With Section");
        let same_name: Vec<_> = apps.iter().filter(|a| a.name == "Invented Notes").collect();
        assert_eq!(same_name.len(), 3);
        let sources: HashSet<_> = same_name.iter().map(|a| a.source.as_str()).collect();
        assert_eq!(sources, HashSet::from(["local", "system", "flatpak"]));
        let ids: HashSet<_> = same_name.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids.len(), 3);
        for app in &same_name {
            let entry = app.entry();
            assert_eq!(entry.id, app.id);
            assert!(entry.launch.ends_with(&format!("{}.desktop", app.id)));
        }
    }

    #[test]
    fn try_exec_only_show_in_and_not_show_in() {
        let tree = TempTree::new("visibility");
        tree.write("applications/org.invented.desktoponly.desktop", "[Desktop Entry]\nType=Application\nName=Desktop Only\nOnlyShowIn=InventedDesk;\nExec=/usr/bin/invented-only\n");
        tree.write("applications/org.invented.notdesk.desktop", "[Desktop Entry]\nType=Application\nName=Not On Invented\nNotShowIn=InventedDesk;\nExec=/usr/bin/invented-not\n");
        tree.write("applications/org.invented.missing.desktop", "[Desktop Entry]\nType=Application\nName=Missing Binary\nTryExec=/definitely/not/present/invented-tool\nExec=/usr/bin/whatever\n");
        let dir = vec![(tree.path(), "local")];
        let other = installed_from(&dir, &["OtherDesk".into()]);
        assert!(!other.iter().any(|a| a.id == "org.invented.desktoponly"));
        assert!(other.iter().any(|a| a.id == "org.invented.notdesk"));
        assert!(!other.iter().any(|a| a.id == "org.invented.missing"));
        let matching = installed_from(&dir, &["InventedDesk".into()]);
        assert!(matching.iter().any(|a| a.id == "org.invented.desktoponly"));
        assert!(!matching.iter().any(|a| a.id == "org.invented.notdesk"));
    }

    #[test]
    fn resolution_by_id_name_class_exec_and_refresh_on_miss() {
        let tree = TempTree::new("resolution");
        tree.write(
            "applications/org.invented.star.Maps.desktop",
            "[Desktop Entry]\nType=Application\nName=Star Charts\nName[tr]=Yıldız Haritaları\nGenericName=Sky Atlas\nStartupWMClass=starcharts-class\nExec=\"/opt/star bin/star-charts\" --flag %U\n",
        );
        let apps = scan_one(&tree, "local");
        let app = &apps[0];
        for name in [
            "org.invented.star.Maps",
            "Maps",
            "Star Charts",
            "  star   charts ",
            "Yıldız Haritaları",
            "Sky Atlas",
            "starcharts-class",
            "star-charts",
            "org.invented.star.Maps.desktop",
        ] {
            assert!(app.is(name), "should match {name:?}");
        }
        assert!(!app.is("star") && !app.is("") && !app.is("charts"));
        assert!(app.matches_desktop_id("org.invented.star.Maps"));
        assert!(app.matches_desktop_id("org.invented.star.Maps.desktop"));

        let mut registry = Registry::new(apps);
        let mut reloads = 0;
        let found = registry.resolve("Star Charts", || {
            reloads += 1;
            installed_from(&[(tree.path(), "local")], &[])
        });
        assert_eq!(found.unwrap().id, "org.invented.star.Maps");
        assert_eq!(reloads, 0, "existing hit must not rescan");

        assert!(registry.find("Later Invented").is_none());
        tree.write(
            "applications/org.invented.later.desktop",
            "[Desktop Entry]\nType=Application\nName=Later Invented\nStartupWMClass=later-class\nExec=/opt/later/bin/later-run %U\n",
        );
        let found = registry.resolve("later-run", || {
            reloads += 1;
            installed_from(&[(tree.path(), "local")], &[])
        });
        assert_eq!(found.unwrap().id, "org.invented.later");
        assert_eq!(reloads, 1, "a miss rescans once");
        assert_eq!(registry.apps().len(), 2);
        assert!(registry.find_desktop_id("org.invented.later.desktop").is_some());
    }

    #[test]
    fn words_handles_and_mimeapps_parsing() {
        assert_eq!(words("env A=1 \"/opt/My App/run\" --x=%f %U 100%%"), ["env", "A=1", "/opt/My App/run", "--x=", "100%"]);
        assert_eq!(words("\"/opt/Invented Bin/app\" --with=\"two words\" %F"), ["/opt/Invented Bin/app", "--with=two words"]);
        assert_eq!(url_scheme("aurora://open/document"), Some("aurora".into()));
        assert_eq!(url_scheme("mailto:someone@example.invalid"), Some("mailto".into()));
        assert_eq!(url_scheme("/usr/bin/app"), None);
        assert_eq!(url_scheme("--flag=value"), None);

        let tree = TempTree::new("mimeapps");
        tree.write(
            "applications/org.invented.handler.desktop",
            "[Desktop Entry]\nType=Application\nName=Invented Handler\nExec=/opt/invented-handler %U https://open.invalid/start\nMimeType=x-scheme-handler/aurora;\n",
        );
        let apps = scan_one(&tree, "local");
        assert!(apps[0].handles.contains(&"aurora".to_string()));
        assert!(apps[0].handles.contains(&"x-scheme-handler/aurora".to_string()));
        assert!(apps[0].handles.contains(&"https".to_string()), "{:?}", apps[0].handles);

        let text = "[Default Applications]\nx-scheme-handler/aurora=org.invented.handler.desktop;fallback.invalid.desktop;\n";
        let (default, _) = mimeapps_lookup_text(text, "x-scheme-handler/aurora");
        assert_eq!(default.as_deref(), Some("org.invented.handler"));
        let added = "[Added Associations]\nx-scheme-handler/aurora=org.invented.handler.desktop;\n";
        let (default, assoc) = mimeapps_lookup_text(added, "x-scheme-handler/aurora");
        assert!(default.is_none());
        assert_eq!(assoc.as_deref(), Some("org.invented.handler"));
        assert_eq!(first_desktop_token("Default application for 'x-scheme-handler/aurora': org.invented.handler.desktop"), Some("org.invented.handler".into()));
        assert_eq!(first_desktop_token("none\n"), None);
    }

    #[test]
    fn env_sanitizer_drops_swooplet_isolation_and_preserves_session() {
        let own = PathBuf::from("/opt/invented-swooplet/config");
        let vars: Vec<(OsString, OsString)> = [
            ("SWOOPLET_TRACE", "/tmp/trace"),
            ("SWOOPLET_LOG", "1"),
            ("XDG_CONFIG_HOME", "/opt/invented-swooplet/config/isolated"),
            ("XDG_DATA_HOME", "/home/invented/.local/share"),
            ("XDG_CACHE_HOME", "/home/invented/.cache"),
            ("XDG_RUNTIME_DIR", "/run/user/1234"),
            ("XDG_CURRENT_DESKTOP", "InventedDesk"),
            ("XDG_SESSION_TYPE", "wayland"),
            ("WAYLAND_DISPLAY", "wayland-0"),
            ("DISPLAY", ":0"),
            ("DBUS_SESSION_BUS_ADDRESS", "unix:path=/run/user/1234/bus"),
            ("HOME", "/home/invented"),
            ("PATH", "/usr/bin:/bin"),
            ("LANG", "tr_TR.UTF-8"),
            ("INVENTED_SESSION_FLAG", "keep"),
        ]
        .into_iter()
        .map(|(k, v)| (OsString::from(k), OsString::from(v)))
        .collect();
        let kept = sanitize_env(vars, &[own]);
        let keys: Vec<String> = kept.iter().map(|(k, _)| k.to_string_lossy().into_owned()).collect();
        assert!(!keys.iter().any(|k| k.starts_with("SWOOPLET")));
        assert!(!keys.contains(&"XDG_CONFIG_HOME".to_string()));
        assert!(keys.contains(&"XDG_DATA_HOME".to_string()), "real user XDG data dir is preserved");
        assert!(keys.contains(&"XDG_CACHE_HOME".to_string()));
        for session in ["XDG_RUNTIME_DIR", "XDG_CURRENT_DESKTOP", "XDG_SESSION_TYPE", "WAYLAND_DISPLAY", "DISPLAY", "DBUS_SESSION_BUS_ADDRESS", "HOME", "PATH", "LANG", "INVENTED_SESSION_FLAG"] {
            assert!(keys.contains(&session.to_string()), "session env {session} must survive");
        }

        // In an isolated temp tree, profile XDG overrides pointing there are removed too.
        let iso = TempTree::new("env");
        let own = iso.path().join("config/app.swooplet.desktop");
        let vars: Vec<(OsString, OsString)> = [
            ("XDG_CONFIG_HOME", iso.path().join("config").to_string_lossy().into_owned()),
            ("XDG_DATA_HOME", iso.path().join("data").to_string_lossy().into_owned()),
            ("XDG_CACHE_HOME", iso.path().join("cache").to_string_lossy().into_owned()),
            ("XDG_RUNTIME_DIR", "/run/user/42".into()),
        ]
        .into_iter()
        .map(|(k, v)| (OsString::from(k), OsString::from(v)))
        .collect();
        let kept = sanitize_env(vars, &[own]);
        let keys: Vec<String> = kept.iter().map(|(k, _)| k.to_string_lossy().into_owned()).collect();
        assert_eq!(keys, vec!["XDG_RUNTIME_DIR"]);
    }

    #[test]
    fn fixtures_only_and_no_hardcoded_common_choices() {
        let tree = TempTree::new("invented-only");
        tree.write("applications/org.invented.solo.desktop", "[Desktop Entry]\nType=Application\nName=Invented Solo Tool\nExec=/opt/invented/solo\n");
        let apps = scan_one(&tree, "local");
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].id, "org.invented.solo");
        assert_eq!(apps[0].entry().names[0], "Invented Solo Tool");
        // An unrelated query must not resolve to anything fabricated.
        let registry = Registry::new(apps);
        assert!(registry.find("something that is not installed").is_none());
    }
}
