//! Updates for the app, the model and the live words (Earlybird).
//!
//! Sources are only the public ones: the app from GitHub releases of
//! kareem-g/swooplet, the model (Omni GGUF + mmproj) from the Hugging Face
//! repo kareemgameel/Swooplet-Omni-2B, and Earlybird from its own public
//! Hugging Face repo (the same one the build scripts download it from).
//! Nothing personal is baked in: no machine, folder or key of anybody.
//!
//! Safety rules, in order: a download may resume, it is only used after its
//! size and SHA-256 match, the old files are copied aside before anything is
//! swapped, and a swap that fails puts the old files back. Settings and
//! memory live in the config folder, which this module never touches.
//! Offline is normal: a failed check is remembered quietly and retried later,
//! it never blocks or nags.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const APP_REPO: &str = "kareem-g/swooplet";
pub const MODEL_REPO: &str = "kareemgameel/Swooplet-Omni-2B";
pub const VOICE_REPO: &str = "sahilmahendrakar/Earlybird-29M";

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    App,
    Model,
    Voice,
}
impl Kind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Kind::App => "app",
            Kind::Model => "model",
            Kind::Voice => "voice",
        }
    }
    pub fn of(s: &str) -> Option<Kind> {
        match s {
            "app" => Some(Kind::App),
            "model" => Some(Kind::Model),
            "voice" => Some(Kind::Voice),
            _ => None,
        }
    }
    pub fn label(&self) -> &'static str {
        match self {
            Kind::App => "Swooplet",
            Kind::Model => "The model",
            Kind::Voice => "Live words (Earlybird)",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct File {
    pub name: String,
    pub url: String,
    pub size: u64,
    /// lower-case hex; empty when the source publishes none
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    pub kind: Kind,
    /// release tag, or the Hugging Face commit the files come from
    pub id: String,
    pub title: String,
    /// the changelog, as the release or commit wrote it
    pub notes: String,
    pub size: u64,
    pub files: Vec<File>,
    /// where a person can read about it
    pub page: String,
}
impl Offer {
    /// The same name the skip/snooze lists remember it by.
    pub fn key(&self) -> String {
        format!("{}:{}", self.kind.as_str(), self.id)
    }
    pub fn json(&self) -> Value {
        json!({
            "kind": self.kind.as_str(), "id": self.id, "title": self.title, "notes": self.notes,
            "size": self.size, "size_text": size_text(self.size), "page": self.page,
            "files": self.files.iter().map(|f| json!({"name": f.name, "url": f.url, "size": f.size, "sha256": f.sha256})).collect::<Vec<_>>(),
        })
    }
    pub fn of_json(v: &Value) -> Option<Offer> {
        let kind = Kind::of(v["kind"].as_str()?)?;
        let files = v["files"].as_array()?.iter().filter_map(|f| {
            Some(File { name: f["name"].as_str()?.into(), url: f["url"].as_str()?.into(), size: f["size"].as_u64().unwrap_or(0), sha256: f["sha256"].as_str().unwrap_or_default().into() })
        }).collect::<Vec<_>>();
        Some(Offer {
            kind,
            id: v["id"].as_str()?.into(),
            title: v["title"].as_str().unwrap_or_default().into(),
            notes: v["notes"].as_str().unwrap_or_default().into(),
            size: v["size"].as_u64().unwrap_or_else(|| files.iter().map(|f| f.size).sum()),
            files,
            page: v["page"].as_str().unwrap_or_default().into(),
        })
    }
}

pub fn size_text(n: u64) -> String {
    match n {
        0 => "unknown size".into(),
        n if n < 1_000_000 => format!("{} KB", (n as f64 / 1e3).round()),
        n if n < 1_000_000_000 => format!("{:.0} MB", n as f64 / 1e6),
        n => format!("{:.1} GB", n as f64 / 1e9),
    }
}

/// "v0.2.1", "0.2", "v1.0.0-beta.3" -> (0,2,1) etc. None for tags like "mac-42".
pub fn version(tag: &str) -> Option<(u64, u64, u64)> {
    let t = tag.trim().trim_start_matches(['v', 'V']);
    let core = t.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let a: u64 = parts.next()?.parse().ok()?;
    let b: u64 = parts.next().unwrap_or("0").parse().ok()?;
    let c: u64 = parts.next().unwrap_or("0").parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((a, b, c))
}

// ---------- what the person chose, and what we remember ----------

#[derive(Clone, Debug, PartialEq)]
pub struct Prefs {
    /// check by itself and alert; installing always waits for Update
    pub auto: bool,
    /// "hourly" | "daily" | "weekly" | "manual"
    pub interval: String,
    /// "stable" | "beta"
    pub channel: String,
}
impl Default for Prefs {
    fn default() -> Self {
        Prefs { auto: true, interval: "daily".into(), channel: "stable".into() }
    }
}
impl Prefs {
    pub fn interval_secs(&self) -> Option<i64> {
        match self.interval.as_str() {
            "hourly" => Some(3600),
            "daily" => Some(86_400),
            "weekly" => Some(604_800),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Backup {
    pub kind: Kind,
    /// what was installed over it
    pub id: String,
    pub dir: String,
    /// file names that were there before (the rest are removed on rollback)
    pub present: Vec<String>,
    /// every file name the update brought
    pub files: Vec<String>,
    pub created: i64,
}
impl Default for Kind {
    fn default() -> Self {
        Kind::App
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub last_check: i64,
    /// after a failure, do not try again before this
    pub next_try: i64,
    pub last_error: String,
    /// offer keys the person skipped for good
    pub skipped: Vec<String>,
    pub snoozed_key: String,
    pub snoozed_until: i64,
    /// the newest beta tag seen when beta was first switched on, so switching
    /// to beta does not alert about a build that is already installed
    pub beta_baseline: String,
    /// offers waiting for an answer, kept across restarts
    pub offers: Vec<Offer>,
    pub backups: Vec<Backup>,
    /// an app update was swapped in and has not proven itself yet
    pub pending_app: String,
    pub pending_tries: u64,
}
impl State {
    pub fn load(file: &Path) -> State {
        std::fs::read_to_string(file).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()).map(|v| State::of_json(&v)).unwrap_or_default()
    }
    pub fn save(&self, file: &Path) -> Result<(), String> {
        if let Some(d) = file.parent() {
            std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        let new = file.with_extension("new");
        std::fs::write(&new, serde_json::to_string_pretty(&self.json()).unwrap_or_default())
            .and_then(|_| std::fs::rename(&new, file))
            .map_err(|e| format!("The update state could not be saved: {e}"))
    }
    pub fn json(&self) -> Value {
        json!({
            "last_check": self.last_check, "next_try": self.next_try, "last_error": self.last_error,
            "skipped": self.skipped, "snoozed_key": self.snoozed_key, "snoozed_until": self.snoozed_until,
            "beta_baseline": self.beta_baseline, "offers": self.offers.iter().map(|o| o.json()).collect::<Vec<_>>(),
            "backups": self.backups.iter().map(|b| json!({"kind": b.kind.as_str(), "id": b.id, "dir": b.dir, "present": b.present, "files": b.files, "created": b.created})).collect::<Vec<_>>(),
            "pending_app": self.pending_app, "pending_tries": self.pending_tries,
        })
    }
    pub fn of_json(v: &Value) -> State {
        let list = |k: &str| v[k].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
        State {
            last_check: v["last_check"].as_i64().unwrap_or(0),
            next_try: v["next_try"].as_i64().unwrap_or(0),
            last_error: v["last_error"].as_str().unwrap_or_default().into(),
            skipped: list("skipped"),
            snoozed_key: v["snoozed_key"].as_str().unwrap_or_default().into(),
            snoozed_until: v["snoozed_until"].as_i64().unwrap_or(0),
            beta_baseline: v["beta_baseline"].as_str().unwrap_or_default().into(),
            offers: v["offers"].as_array().map(|a| a.iter().filter_map(Offer::of_json).collect()).unwrap_or_default(),
            backups: v["backups"].as_array().map(|a| {
                a.iter().filter_map(|b| {
                    Some(Backup {
                        kind: Kind::of(b["kind"].as_str()?)?,
                        id: b["id"].as_str().unwrap_or_default().into(),
                        dir: b["dir"].as_str()?.into(),
                        present: b["present"].as_array().map(|p| p.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default(),
                        files: b["files"].as_array().map(|p| p.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default(),
                        created: b["created"].as_i64().unwrap_or(0),
                    })
                }).collect()
            }).unwrap_or_default(),
            pending_app: v["pending_app"].as_str().unwrap_or_default().into(),
            pending_tries: v["pending_tries"].as_u64().unwrap_or(0),
        }
    }
    /// The newest backup of a kind, if the person wants to go back.
    pub fn backup(&self, kind: Kind) -> Option<&Backup> {
        self.backups.iter().rev().find(|b| b.kind == kind)
    }
}

/// Is an automatic check due? Off and manual never are; offline waits.
pub fn due(prefs: &Prefs, state: &State, now: i64) -> bool {
    if !prefs.auto {
        return false;
    }
    let Some(every) = prefs.interval_secs() else { return false };
    now >= state.next_try && now - state.last_check >= every
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Alert,
    Skipped,
    Snoozed,
}
pub fn decide(offer: &Offer, state: &State, now: i64) -> Decision {
    if state.skipped.contains(&offer.key()) {
        Decision::Skipped
    } else if state.snoozed_key == offer.key() && now < state.snoozed_until {
        Decision::Snoozed
    } else {
        Decision::Alert
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Update,
    Later,
    Skip,
}
/// What the person said to an update alert, by voice or typing. Only whole,
/// short answers count, so a normal command is never stolen.
pub fn spoken(text: &str) -> Option<Action> {
    let t = text.trim().trim_matches(|c: char| " .!?؟،,".contains(c)).to_lowercase();
    let t = t.replace('ّ', "").replace('ً', "").replace('ٌ', "").replace('ٍ', "");
    match t.as_str() {
        "update" | "update now" | "yes update" | "install" | "install it" | "حدث" | "حدّث" | "تحديث" | "حدث الان" | "حدث الآن" | "نعم حدث" => Some(Action::Update),
        "later" | "remind me later" | "not now" | "لاحقا" | "لاحقاً" | "بعدين" | "مش دلوقتي" => Some(Action::Later),
        "skip" | "skip this" | "skip this version" | "ignore" | "تخطي" | "تخطى" | "تجاهل" => Some(Action::Skip),
        _ => None,
    }
}

// ---------- reading the sources (pure: fixtures in, offer out) ----------

fn asset_for<'a>(assets: &'a [Value], platform: &str) -> Option<&'a Value> {
    let name = |a: &Value| a["name"].as_str().unwrap_or_default().to_lowercase();
    assets.iter().find(|a| {
        let n = name(a);
        match platform {
            "macos" => n.ends_with(".dmg"),
            // the app package, never the separate model package
            "linux" => n.ends_with(".deb") && !n.contains("model"),
            "windows" => n.ends_with(".msi") || n.ends_with(".exe"),
            _ => false,
        }
    })
}

/// The newest app release for this channel and platform, if it is newer than
/// what runs. Beta tags without a version number ("mac-42") compare against
/// the baseline tag remembered when beta was first seen.
pub fn parse_releases(v: &Value, channel: &str, platform: &str, current: &str, baseline: &str) -> Option<Offer> {
    let releases = v.as_array()?;
    for r in releases {
        if r["draft"].as_bool().unwrap_or(false) {
            continue;
        }
        let pre = r["prerelease"].as_bool().unwrap_or(false);
        if channel != "beta" && pre {
            continue;
        }
        let tag = r["tag_name"].as_str()?;
        let assets: Vec<Value> = r["assets"].as_array().cloned().unwrap_or_default();
        let Some(asset) = asset_for(&assets, platform) else { continue };
        match (version(tag), version(current)) {
            (Some(new), Some(cur)) if new <= cur => continue,
            (Some(_), _) => {}
            (None, _) => {
                // a numbered test build: only newer than the baseline counts,
                // and the first sight of one becomes the baseline (no alert)
                if baseline.is_empty() || baseline == tag {
                    continue;
                }
            }
        }
        let file = File {
            name: asset["name"].as_str().unwrap_or_default().into(),
            url: asset["browser_download_url"].as_str().unwrap_or_default().into(),
            size: asset["size"].as_u64().unwrap_or(0),
            // GitHub publishes "sha256:<hex>" for release assets
            sha256: asset["digest"].as_str().unwrap_or_default().strip_prefix("sha256:").unwrap_or_default().to_lowercase(),
        };
        if file.url.is_empty() {
            continue;
        }
        return Some(Offer {
            kind: Kind::App,
            id: tag.into(),
            title: r["name"].as_str().filter(|n| !n.is_empty()).unwrap_or(tag).into(),
            notes: r["body"].as_str().unwrap_or_default().trim().into(),
            size: file.size,
            files: vec![file],
            page: r["html_url"].as_str().unwrap_or_default().into(),
        });
    }
    None
}

/// The quantization token in a GGUF name: Q8_0, Q4_K_M, ...
pub fn quant(name: &str) -> Option<String> {
    let up = name.to_uppercase();
    let b = up.as_bytes();
    let mut i = 0;
    while i + 2 < b.len() {
        if b[i] == b'Q' && b[i + 1].is_ascii_digit() && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_')) {
            let mut j = i + 2;
            while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_') { j += 1; }
            let token = up[i..j].trim_end_matches('_').to_string();
            if token.len() > 2 { return Some(token); }
        }
        i += 1;
    }
    None
}

/// Which quantization is already installed in the model folders? Keeping the
/// same one means the app uses either Q8_0 or Q4_K_M, never both.
pub fn installed_quant(dirs: &[std::path::PathBuf]) -> Option<String> {
    for dir in dirs {
        let Ok(rd) = std::fs::read_dir(dir) else { continue };
        let names: Vec<String> = rd.flatten().filter_map(|e| e.file_name().into_string().ok()).filter(|n| n.to_lowercase().ends_with(".gguf")).collect();
        let has = |sense: bool| names.iter().any(|n| n.to_lowercase().contains("mmproj") == sense);
        if !has(false) || !has(true) { continue; }
        if let Some(main) = names.iter().find(|n| !n.to_lowercase().contains("mmproj")) {
            if let Some(q) = quant(main) {
                if names.iter().any(|n| n.to_lowercase().contains("mmproj") && quant(n).as_deref() == Some(q.as_str())) {
                    return Some(q);
                }
            }
        }
    }
    None
}

/// Which files of a Hugging Face repo make up this kind of update.
fn wanted(kind: Kind, name: &str) -> bool {
    let n = name.to_lowercase();
    match kind {
        // the Omni model and the part that sees and hears travel as a pair
        Kind::Model => n.ends_with(".gguf"),
        Kind::Voice => n == "earlybird.safetensors" || n == "tokenizer.json",
        Kind::App => false,
    }
}

/// A Hugging Face model answer (?blobs=true) as an offer. The commit is the
/// version; LFS files carry their SHA-256 as the object id.
pub fn parse_hf(v: &Value, kind: Kind, repo: &str, web: &str, notes: &str) -> Option<Offer> {
    parse_hf_prefer(v, kind, repo, web, notes, None)
}

/// Like `parse_hf`, but for the model it keeps the same quantization that is
/// already installed when there is one. A fresh download picks one complete
/// pair (the smallest, Q4_K_M), never both Q8_0 and Q4_K_M.
pub fn parse_hf_prefer(v: &Value, kind: Kind, repo: &str, web: &str, notes: &str, prefer: Option<&str>) -> Option<Offer> {
    let rev = v["sha"].as_str().filter(|s| !s.is_empty())?;
    let mut files: Vec<File> = v["siblings"].as_array()?.iter().filter_map(|s| {
        let name = s["rfilename"].as_str()?;
        if !wanted(kind, name) {
            return None;
        }
        Some(File {
            name: name.into(),
            url: format!("{web}/{repo}/resolve/{rev}/{name}"),
            size: s["lfs"]["size"].as_u64().or_else(|| s["size"].as_u64()).unwrap_or(0),
            sha256: s["lfs"]["oid"].as_str().unwrap_or_default().to_lowercase(),
        })
    }).collect();
    files.sort_by(|a, b| a.name.cmp(&b.name));
    if kind == Kind::Model {
        // A repo can publish several quantizations. Pick exactly one complete
        // pair (main weights + mmproj): the installed quantization when there
        // is one, otherwise the smallest pair.
        let is_sense = |f: &File| f.name.to_lowercase().contains("mmproj");
        let mains: Vec<&File> = files.iter().filter(|f| !is_sense(f)).collect();
        let senses: Vec<&File> = files.iter().filter(|f| is_sense(f)).collect();
        let mut pairs: Vec<(String, &File, &File)> = Vec::new();
        for a in &mains {
            let Some(q) = quant(&a.name) else { continue };
            if let Some(b) = senses.iter().find(|b| quant(&b.name).as_deref() == Some(q.as_str())) {
                pairs.push((q, *a, *b));
            }
        }
        let pick = prefer.and_then(|want| pairs.iter().find(|(q, _, _)| q.eq_ignore_ascii_case(want)).cloned())
            .or_else(|| pairs.iter().min_by_key(|(_, a, b)| a.size.saturating_add(b.size)).cloned())
            .map(|(_, a, b)| (a.clone(), b.clone()))
            .or_else(|| {
                let small = |list: &[&File]| list.iter().min_by_key(|f| if f.size == 0 { u64::MAX } else { f.size }).map(|f| (*f).clone());
                small(&mains).zip(small(&senses))
            });
        files = match pick {
            Some((a, b)) => vec![a, b],
            None => return None,
        };
    }
    if files.is_empty() {
        return None;
    }
    Some(Offer {
        kind,
        id: rev.into(),
        title: format!("{} {}", kind.label(), &rev[..rev.len().min(7)]),
        notes: notes.trim().into(),
        size: files.iter().map(|f| f.size).sum(),
        files,
        page: format!("{web}/{repo}"),
    })
}

/// The newest commit message of a Hugging Face repo: its changelog line.
pub fn parse_commits(v: &Value) -> String {
    v.as_array().and_then(|a| a.first()).map(|c| {
        let title = c["title"].as_str().unwrap_or_default();
        let msg = c["message"].as_str().unwrap_or_default();
        if msg.is_empty() || msg == title { title.into() } else { format!("{title}\n{msg}") }
    }).unwrap_or_default()
}

pub fn sha256_of(file: &Path) -> Result<String, String> {
    let mut f = std::fs::File::open(file).map_err(|e| e.to_string())?;
    let mut h = Sha256::new();
    let mut buf = [0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// True when what is on this computer is not what the offer would bring.
/// Size first (cheap); same size still gets hashed, a model file is big but
/// hashing it once per check is seconds, and a wrong "same" would hide an
/// update forever.
pub fn differs(offer: &Offer, dir: &Path) -> bool {
    offer.files.iter().any(|f| {
        let local = dir.join(&f.name);
        match std::fs::metadata(&local) {
            Err(_) => true,
            Ok(m) if f.size != 0 && m.len() != f.size => true,
            Ok(_) if !f.sha256.is_empty() => sha256_of(&local).map(|h| h != f.sha256).unwrap_or(true),
            Ok(_) => false,
        }
    })
}

// ---------- downloading: resume, verify, only then use ----------

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder().timeout_connect(Some(Duration::from_secs(15))).http_status_as_error(false).build().into()
}

/// Downloads one file into `dir`, resuming a `.part` left by an earlier try.
/// Returns the finished path only when size and SHA-256 (when published)
/// match; a bad hash deletes the part so the next try starts clean.
pub fn download(file: &File, dir: &Path, progress: &mut dyn FnMut(u64, u64)) -> Result<PathBuf, String> {
    download_with(&agent(), file, dir, progress)
}
fn download_with(agent: &ureq::Agent, file: &File, dir: &Path, progress: &mut dyn FnMut(u64, u64)) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let done = dir.join(&file.name);
    if done.exists() && (file.size == 0 || std::fs::metadata(&done).map(|m| m.len()).unwrap_or(0) == file.size)
        && (file.sha256.is_empty() || sha256_of(&done).map(|h| h == file.sha256).unwrap_or(false)) {
        progress(file.size, file.size);
        return Ok(done);
    }
    let part = dir.join(format!("{}.part", file.name));
    let have = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    let mut req = agent.get(&file.url).header("User-Agent", "Swooplet-updater");
    if have > 0 && (file.size == 0 || have < file.size) {
        req = req.header("Range", &format!("bytes={have}-"));
    }
    let resp = req.call().map_err(|_| "I can't reach the update. Is this computer online?".to_string())?;
    let status = resp.status().as_u16();
    let resume = have > 0 && status == 206;
    if status != 200 && status != 206 {
        return Err(format!("The download did not work (error {status}). Nothing was changed"));
    }
    let mut out = std::fs::OpenOptions::new().create(true).write(true).append(resume).truncate(!resume).open(&part).map_err(|e| e.to_string())?;
    let mut got = if resume { have } else { 0 };
    let mut reader = resp.into_body().into_reader();
    let mut buf = [0u8; 1 << 16];
    loop {
        let n = reader.read(&mut buf).map_err(|_| "The download broke off. It will continue where it stopped".to_string())?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        got += n as u64;
        progress(got, file.size);
    }
    out.flush().map_err(|e| e.to_string())?;
    drop(out);
    if file.size != 0 && got != file.size {
        return Err("The download broke off. It will continue where it stopped".into());
    }
    if !file.sha256.is_empty() && sha256_of(&part)? != file.sha256 {
        let _ = std::fs::remove_file(&part);
        return Err("The downloaded file does not match its fingerprint, so it was thrown away. Nothing was changed".into());
    }
    std::fs::rename(&part, &done).map_err(|e| e.to_string())?;
    Ok(done)
}

// ---------- swapping files in, and going back ----------

fn copy_over(from: &Path, to: &Path) -> Result<(), String> {
    if let Some(d) = to.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    // beside it first, then rename: a crash never leaves half a file
    let tmp = to.with_extension("new");
    std::fs::copy(from, &tmp).and_then(|_| std::fs::rename(&tmp, to)).map_err(|e| e.to_string())
}

/// Puts the staged files of an offer into `target`, copying what was there
/// into `backup_root` first. Any failure restores the old files.
pub fn install_files(offer: &Offer, staged: &Path, target: &Path, backup_root: &Path, at: i64) -> Result<Backup, String> {
    let dir = backup_root.join(format!("{}-{}", offer.kind.as_str(), at));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(target).map_err(|e| e.to_string())?;
    let mut present = Vec::new();
    for f in &offer.files {
        let old = target.join(&f.name);
        if old.exists() {
            copy_over(&old, &dir.join(&f.name))?;
            present.push(f.name.clone());
        }
    }
    let backup = Backup { kind: offer.kind, id: offer.id.clone(), dir: dir.display().to_string(), present, files: offer.files.iter().map(|f| f.name.clone()).collect(), created: at };
    for f in &offer.files {
        if let Err(e) = copy_over(&staged.join(&f.name), &target.join(&f.name)) {
            let _ = rollback_files(&backup, offer, target);
            return Err(format!("The update could not be put in place ({e}). The old files are back"));
        }
    }
    Ok(backup)
}

/// Puts a backup back. Files the update added that were not there before go.
pub fn rollback_files(backup: &Backup, offer: &Offer, target: &Path) -> Result<(), String> {
    for f in &offer.files {
        let to = target.join(&f.name);
        if backup.present.contains(&f.name) {
            copy_over(&Path::new(&backup.dir).join(&f.name), &to)?;
        } else if to.exists() {
            std::fs::remove_file(&to).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

// ---------- checking the sources ----------

/// Where the model and voice files live on this computer, for "is it newer".
#[derive(Default)]
pub struct Locals {
    /// every folder the files may already live in (downloaded, then bundled);
    /// an update is only offered when none of them holds the new files
    pub model_dirs: Vec<PathBuf>,
    pub voice_dirs: Vec<PathBuf>,
    /// the person picked their own model files: never offer to replace them
    pub custom_model: bool,
}

pub struct Checker {
    pub github_api: String,
    pub hf_api: String,
    pub hf_web: String,
}
impl Default for Checker {
    fn default() -> Self {
        Checker { github_api: "https://api.github.com".into(), hf_api: "https://huggingface.co/api".into(), hf_web: "https://huggingface.co".into() }
    }
}
impl Checker {
    fn get(&self, url: &str) -> Result<Value, String> {
        let resp = agent().get(url).header("User-Agent", "Swooplet-updater").header("Accept", "application/json")
            .call().map_err(|_| "offline".to_string())?;
        match resp.status().as_u16() {
            200 => {}
            403 | 429 => return Err("the update page is busy".into()),
            n => return Err(format!("error {n}")),
        }
        let mut text = String::new();
        resp.into_body().into_reader().take(4_000_000).read_to_string(&mut text).map_err(|_| "offline".to_string())?;
        serde_json::from_str(&text).map_err(|_| "an answer I don't understand".into())
    }

    /// The newest model files on Hugging Face, independent of other updates.
    /// Used for the first-run download when the app ships without weights.
    pub fn model_offer(&self, repo: &str, web: &str) -> Result<Option<Offer>, String> {
        let v = self.get(&format!("{}/models/{repo}?blobs=true", self.hf_api))?;
        let notes = self.get(&format!("{}/models/{repo}/commits/main", self.hf_api)).map(|c| parse_commits(&c)).unwrap_or_default();
        Ok(parse_hf(&v, Kind::Model, repo, web, &notes))
    }

    /// One check of all three sources. Offers that survive skip/snooze come
    /// back; state is updated either way. All sources unreachable is one
    /// quiet error, never three, and the next try waits an hour.
    pub fn check(&self, prefs: &Prefs, platform: &str, current: &str, locals: &Locals, state: &mut State, at: i64) -> Result<Vec<Offer>, String> {
        let mut offers = Vec::new();
        let mut errors = Vec::new();

        match self.get(&format!("{}/repos/{APP_REPO}/releases?per_page=20", self.github_api)) {
            Ok(v) => {
                // first sight of a beta build: remember it, do not alert
                if prefs.channel == "beta" && state.beta_baseline.is_empty() {
                    if let Some(tag) = v.as_array().and_then(|a| a.iter().find(|r| !r["draft"].as_bool().unwrap_or(false)))
                        .and_then(|r| r["tag_name"].as_str()).filter(|t| version(t).is_none()) {
                        state.beta_baseline = tag.into();
                    }
                }
                if let Some(o) = parse_releases(&v, &prefs.channel, platform, current, &state.beta_baseline) {
                    offers.push(o);
                }
            }
            Err(e) => errors.push(e),
        }
        for (kind, repo, dirs) in [(Kind::Model, MODEL_REPO, &locals.model_dirs), (Kind::Voice, VOICE_REPO, &locals.voice_dirs)] {
            if kind == Kind::Model && locals.custom_model {
                continue;
            }
            if dirs.is_empty() {
                continue;
            }
            match self.get(&format!("{}/models/{repo}?blobs=true", self.hf_api)) {
                Ok(v) => {
                    let notes = self.get(&format!("{}/models/{repo}/commits/main", self.hf_api)).map(|c| parse_commits(&c)).unwrap_or_default();
                    let prefer = if kind == Kind::Model { installed_quant(dirs) } else { None };
                    if let Some(o) = parse_hf_prefer(&v, kind, repo, &self.hf_web, &notes, prefer.as_deref()) {
                        if dirs.iter().all(|d| differs(&o, d)) {
                            offers.push(o);
                        }
                    }
                }
                Err(e) => errors.push(e),
            }
        }

        state.last_check = at;
        if offers.is_empty() && errors.len() >= 2 {
            state.last_error = "I couldn't check for updates. Is this computer online?".into();
            state.next_try = at + 3600;
            return Err(state.last_error.clone());
        }
        state.last_error = if errors.is_empty() { String::new() } else { "Part of the update check did not answer".into() };
        state.next_try = 0;
        let fresh: Vec<Offer> = offers.into_iter().filter(|o| decide(o, state, at) == Decision::Alert).collect();
        state.offers = fresh.clone();
        Ok(fresh)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};

    fn releases() -> Value {
        json!([
            {"tag_name": "mac-43", "name": "Mac test 43", "prerelease": true, "draft": false, "body": "beta notes", "html_url": "https://example.invalid/beta",
             "assets": [{"name": "Swooplet-Mac.dmg", "size": 100, "digest": "sha256:AA", "browser_download_url": "https://example.invalid/beta.dmg"}]},
            {"tag_name": "v0.2.0", "name": "Swooplet 0.2.0", "prerelease": false, "draft": false, "body": "- faster\n- kinder", "html_url": "https://example.invalid/v020",
             "assets": [
                {"name": "Swooplet_0.2.0_amd64.deb", "size": 200, "digest": "sha256:BB", "browser_download_url": "https://example.invalid/app.deb"},
                {"name": "swooplet-model_0.2.0_all.deb", "size": 999, "digest": "sha256:CC", "browser_download_url": "https://example.invalid/model.deb"},
                {"name": "Swooplet-Mac.dmg", "size": 300, "digest": "sha256:DD", "browser_download_url": "https://example.invalid/app.dmg"},
                {"name": "Swooplet_0.2.0.msi", "size": 400, "digest": "sha256:EE", "browser_download_url": "https://example.invalid/app.msi"}]},
            {"tag_name": "v0.1.0", "name": "old", "prerelease": false, "draft": false, "body": "", "html_url": "", "assets": []}
        ])
    }
    fn hf() -> Value {
        json!({"sha": "abcdef1234567890", "siblings": [
            {"rfilename": "README.md", "size": 10},
            {"rfilename": "Swooplet-Omni-2B.Q4_K_M.gguf", "lfs": {"oid": "11", "size": 1000}},
            {"rfilename": "Swooplet-Omni-2B.mmproj-Q4_K_M.gguf", "lfs": {"oid": "22", "size": 100}},
            {"rfilename": "earlybird.safetensors", "lfs": {"oid": "33", "size": 50}},
            {"rfilename": "tokenizer.json", "size": 5}]})
    }

    #[test]
    fn channels_and_platforms_pick_the_right_asset() {
        let v = releases();
        let stable = parse_releases(&v, "stable", "linux", "0.1.0", "").unwrap();
        assert_eq!((stable.id.as_str(), stable.files[0].name.as_str(), stable.files[0].sha256.as_str()), ("v0.2.0", "Swooplet_0.2.0_amd64.deb", "bb"));
        assert!(stable.notes.contains("faster") && stable.size == 200);
        assert_eq!(parse_releases(&v, "stable", "macos", "0.1.0", "").unwrap().files[0].name, "Swooplet-Mac.dmg");
        assert_eq!(parse_releases(&v, "stable", "windows", "0.1.0", "").unwrap().files[0].name, "Swooplet_0.2.0.msi");
        // already current, or newer than the release: no offer
        assert!(parse_releases(&v, "stable", "linux", "0.2.0", "").is_none());
        assert!(parse_releases(&v, "stable", "linux", "0.3.0", "").is_none());
        // beta: first sight is the baseline, a newer tag after that alerts
        assert_eq!(parse_releases(&v, "beta", "macos", "0.1.0", "").unwrap().id, "v0.2.0", "first beta sight: no beta alert, stable still counts");
        assert_eq!(parse_releases(&v, "beta", "macos", "0.1.0", "mac-42").unwrap().id, "mac-43");
        assert!(parse_releases(&v, "beta", "macos", "0.2.0", "mac-43").is_none());
    }

    #[test]
    fn hf_manifest_pairs_model_and_mmproj() {
        let m = parse_hf(&hf(), Kind::Model, MODEL_REPO, "https://huggingface.co", "better ears").unwrap();
        assert_eq!(m.files.len(), 2);
        assert_eq!(m.size, 1100);
        assert!(m.files[0].url.ends_with("/resolve/abcdef1234567890/Swooplet-Omni-2B.Q4_K_M.gguf"));
        assert_eq!(m.notes, "better ears");
        let voice = parse_hf(&hf(), Kind::Voice, VOICE_REPO, "https://huggingface.co", "").unwrap();
        assert_eq!(voice.files.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["earlybird.safetensors", "tokenizer.json"]);
        // a model repo without its mmproj is not an update, it is a breakage
        let broken = json!({"sha": "abc", "siblings": [{"rfilename": "x.gguf", "lfs": {"oid": "1", "size": 1}}]});
        assert!(parse_hf(&broken, Kind::Model, MODEL_REPO, "https://h", "").is_none());
        assert_eq!(parse_commits(&json!([{"title": "New ears", "message": "hears Arabic better"}])), "New ears\nhears Arabic better");
    }

    #[test]
    fn auto_off_manual_and_offline_never_check() {
        let mut s = State::default();
        assert!(due(&Prefs::default(), &s, 1_000_000), "first daily check is due");
        s.last_check = 1_000_000;
        assert!(!due(&Prefs::default(), &s, 1_000_100));
        assert!(due(&Prefs::default(), &s, 1_000_000 + 86_400));
        assert!(!due(&Prefs { auto: false, ..Prefs::default() }, &State::default(), i64::MAX / 2), "toggle off");
        assert!(!due(&Prefs { interval: "manual".into(), ..Prefs::default() }, &State::default(), i64::MAX / 2));
        s.next_try = 2_000_000;
        assert!(!due(&Prefs::default(), &s, 1_500_000), "offline backoff");
    }

    #[test]
    fn skip_and_later_suppress_the_alert() {
        let o = parse_hf(&hf(), Kind::Model, MODEL_REPO, "https://h", "").unwrap();
        let mut s = State::default();
        assert_eq!(decide(&o, &s, 100), Decision::Alert);
        s.snoozed_key = o.key();
        s.snoozed_until = 100 + 86_400;
        assert_eq!(decide(&o, &s, 200), Decision::Snoozed);
        assert_eq!(decide(&o, &s, 100 + 86_401), Decision::Alert, "later means tomorrow, not never");
        s.skipped.push(o.key());
        assert_eq!(decide(&o, &s, i64::MAX / 2), Decision::Skipped);
        assert_eq!(spoken("update"), Some(Action::Update));
        assert_eq!(spoken("Later."), Some(Action::Later));
        assert_eq!(spoken("تخطي"), Some(Action::Skip));
        assert_eq!(spoken("حدث الآن"), Some(Action::Update));
        assert_eq!(spoken("update my spreadsheet"), None, "normal commands are not stolen");
    }

    #[test]
    fn state_survives_a_restart() {
        let dir = std::env::temp_dir().join(format!("swooplet-update-test-{}", std::process::id()));
        let f = dir.join("updates.json");
        let mut s = State { last_check: 42, skipped: vec!["app:v9".into()], beta_baseline: "mac-42".into(), ..State::default() };
        s.offers = vec![parse_hf(&hf(), Kind::Model, MODEL_REPO, "https://h", "n").unwrap()];
        s.save(&f).unwrap();
        assert_eq!(State::load(&f), s);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A tiny HTTP server that honours Range, so resume is really exercised.
    fn serve(body: Vec<u8>, hits: std::sync::Arc<std::sync::Mutex<Vec<String>>>) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut read = BufReader::new(stream.try_clone().unwrap());
                let mut range = String::new();
                loop {
                    let mut line = String::new();
                    if read.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(r) = line.to_lowercase().strip_prefix("range: bytes=") {
                        range = r.trim().trim_end_matches('-').into();
                    }
                }
                hits.lock().unwrap().push(range.clone());
                let from: usize = range.parse().unwrap_or(0);
                let part = &body[from.min(body.len())..];
                let head = if from > 0 {
                    format!("HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nConnection: close\r\n\r\n", part.len(), from, body.len() - 1, body.len())
                } else {
                    format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", part.len())
                };
                let _ = stream.write_all(head.as_bytes()).and_then(|_| stream.write_all(part));
            }
        });
        format!("http://{addr}/file.gguf")
    }

    #[test]
    fn download_resumes_and_verifies() {
        let body: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
        let hits = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let url = serve(body.clone(), hits.clone());
        let dir = std::env::temp_dir().join(format!("swooplet-dl-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // an earlier try got 40% down
        std::fs::write(dir.join("file.gguf.part"), &body[..40_000]).unwrap();
        let want = {
            let f = dir.join("want");
            std::fs::write(&f, &body).unwrap();
            sha256_of(&f).unwrap()
        };
        let file = File { name: "file.gguf".into(), url, size: body.len() as u64, sha256: want };
        let mut seen = Vec::new();
        let got = download(&file, &dir, &mut |g, _| seen.push(g)).unwrap();
        assert_eq!(std::fs::read(&got).unwrap(), body);
        assert_eq!(hits.lock().unwrap().as_slice(), ["40000"], "resumed, did not restart");
        assert_eq!(seen.last(), Some(&(body.len() as u64)));
        // a wrong fingerprint is thrown away, never used
        let bad = File { name: "bad.gguf".into(), sha256: "00".repeat(32), ..file.clone() };
        assert!(download(&bad, &dir, &mut |_, _| {}).is_err());
        assert!(!dir.join("bad.gguf").exists() && !dir.join("bad.gguf.part").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn install_backs_up_rolls_back_and_keeps_settings_and_memory() {
        let root = std::env::temp_dir().join(format!("swooplet-install-test-{}", std::process::id()));
        let (target, staged, backups, config) = (root.join("models"), root.join("staged"), root.join("backups"), root.join("config"));
        for d in [&target, &staged, &config] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(target.join("m.gguf"), "old model").unwrap();
        std::fs::write(staged.join("m.gguf"), "new model!").unwrap();
        std::fs::write(staged.join("m.mmproj.gguf"), "new eyes").unwrap();
        std::fs::write(config.join("settings.json"), "{\"careful\":true}").unwrap();
        std::fs::write(config.join("memory.json"), "[\"likes tea\"]").unwrap();
        let offer = Offer {
            kind: Kind::Model, id: "rev2".into(), title: "t".into(), notes: "n".into(), size: 18, page: String::new(),
            files: vec![File { name: "m.gguf".into(), ..File::default() }, File { name: "m.mmproj.gguf".into(), ..File::default() }],
        };
        assert!(differs(&offer, &target));
        let backup = install_files(&offer, &staged, &target, &backups, 123).unwrap();
        assert_eq!(std::fs::read_to_string(target.join("m.gguf")).unwrap(), "new model!");
        assert_eq!(backup.present, ["m.gguf"]);
        rollback_files(&backup, &offer, &target).unwrap();
        assert_eq!(std::fs::read_to_string(target.join("m.gguf")).unwrap(), "old model");
        assert!(!target.join("m.mmproj.gguf").exists(), "added files go on rollback");
        assert_eq!(std::fs::read_to_string(config.join("settings.json")).unwrap(), "{\"careful\":true}");
        assert_eq!(std::fs::read_to_string(config.join("memory.json")).unwrap(), "[\"likes tea\"]");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn model_picks_one_quantization_and_keeps_the_installed_one() {
        let both = json!({"sha": "abcdef1234567890", "siblings": [
            {"rfilename": "Swooplet-Omni-2B.Q4_K_M.gguf", "lfs": {"oid": "11", "size": 1000}},
            {"rfilename": "Swooplet-Omni-2B.Q8_0.gguf", "lfs": {"oid": "12", "size": 2000}},
            {"rfilename": "Swooplet-Omni-2B.mmproj-Q4_K_M.gguf", "lfs": {"oid": "22", "size": 100}},
            {"rfilename": "Swooplet-Omni-2B.mmproj-Q8_0.gguf", "lfs": {"oid": "23", "size": 200}}
        ]});
        // Fresh download: one complete pair, the smallest (Q4_K_M), not both.
        let fresh = parse_hf(&both, Kind::Model, MODEL_REPO, "https://huggingface.co", "").unwrap();
        assert_eq!(fresh.files.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["Swooplet-Omni-2B.Q4_K_M.gguf", "Swooplet-Omni-2B.mmproj-Q4_K_M.gguf"]);
        assert_eq!(fresh.size, 1100);
        // Installed Q8_0 stays Q8_0; it never switches to Q4_K_M or adds both.
        let keep = parse_hf_prefer(&both, Kind::Model, MODEL_REPO, "https://huggingface.co", "", Some("Q8_0")).unwrap();
        assert_eq!(keep.files.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["Swooplet-Omni-2B.Q8_0.gguf", "Swooplet-Omni-2B.mmproj-Q8_0.gguf"]);
        // A folder with a complete Q8_0 pair is detected as Q8_0.
        let dir = std::env::temp_dir().join(format!("swooplet-quant-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Swooplet-Omni-2B.Q8_0.gguf"), b"m").unwrap();
        std::fs::write(dir.join("Swooplet-Omni-2B.mmproj-Q8_0.gguf"), b"s").unwrap();
        assert_eq!(installed_quant(std::slice::from_ref(&dir)).as_deref(), Some("Q8_0"));
        assert_eq!(quant("Swooplet-Omni-2B.mmproj-Q4_K_M.gguf").as_deref(), Some("Q4_K_M"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn offline_check_is_one_quiet_error() {
        let checker = Checker { github_api: "http://127.0.0.1:1".into(), hf_api: "http://127.0.0.1:1".into(), hf_web: "http://127.0.0.1:1".into() };
        let dir = std::env::temp_dir();
        let locals = Locals { model_dirs: vec![dir.clone()], voice_dirs: vec![dir], custom_model: false };
        let mut s = State::default();
        let r = checker.check(&Prefs::default(), "linux", "0.1.0", &locals, &mut s, 5_000);
        assert!(r.is_err() && s.next_try == 5_000 + 3600 && s.last_error.contains("online"));
    }
}
