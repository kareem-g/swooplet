//! Long-term memory: small typed notes the person has taught Swooplet, kept
//! in one JSON file in a folder the host chooses, and recalled as a short
//! text block the planner can read before it acts.
//!
//! Enabled by default on every platform (desktop Linux/Mac, and the phone,
//! whose commands run in this same brain): no setup, no opt-in. The host
//! just opens it at startup. (A screen archive, if added, is separate and
//! opt-in; this typed memory is not.) A corrupt or truncated file never
//! disables memory: it is quarantined and the latest good backup restored.
//!
//! Clean-room implementation inspired by the "Computer Memory" concept in
//! Freefall (MIT) and MiniSkydive (Apache-2.0). No code was copied from
//! either project; only the idea of typed, recallable memories is borrowed.
//!
//! Secrets are never stored: anything that looks like a password, token or
//! key (English or Arabic) is rejected by [`Memory::remember`].

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// File inside the memory folder.
pub const FILE_NAME: &str = "memory.json";
/// Core typed memory is on by default everywhere; hosts must not gate
/// opening it behind a setting or first-run setup.
pub const ENABLED_BY_DEFAULT: bool = true;
/// Current on-disk schema. Version 1 (no checksum) still loads and is
/// migrated on the next save.
pub const SCHEMA_VERSION: u64 = 2;
/// Rotating backups kept beside the main file (memory.json.bak1..bak3).
pub const BACKUPS_KEPT: usize = 3;
/// A good default size for the block injected into the planner prompt.
pub const DEFAULT_RECALL_CHARS: usize = 1200;
const MAX_ENTRIES: usize = 500;
const MAX_TEXT_CHARS: usize = 500;
const MAX_TAGS: usize = 8;

/// What sort of thing a memory is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// The person corrected something Swooplet did.
    Correction,
    /// A standing instruction: always / never do this.
    Rule,
    /// Something about an app on this computer.
    App,
    /// Something about a website.
    Site,
    /// How to do a repeated job, step by step.
    Procedure,
    /// Something that happened once.
    Episode,
    /// How the person likes things done.
    Preference,
    /// Something about a person.
    Person,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Correction => "correction",
            Kind::Rule => "rule",
            Kind::App => "app",
            Kind::Site => "site",
            Kind::Procedure => "procedure",
            Kind::Episode => "episode",
            Kind::Preference => "preference",
            Kind::Person => "person",
        }
    }

    pub fn parse(s: &str) -> Option<Kind> {
        match s.trim().to_ascii_lowercase().as_str() {
            "correction" => Some(Kind::Correction),
            "rule" => Some(Kind::Rule),
            "app" => Some(Kind::App),
            "site" | "website" => Some(Kind::Site),
            "procedure" => Some(Kind::Procedure),
            "episode" => Some(Kind::Episode),
            "preference" => Some(Kind::Preference),
            "person" | "people" => Some(Kind::Person),
            _ => None,
        }
    }

    /// Corrections, rules and preferences stand even when the current
    /// request does not mention them; the rest must match the request.
    fn standing(self) -> bool {
        matches!(self, Kind::Correction | Kind::Rule | Kind::Preference)
    }

    fn weight(self) -> f64 {
        match self {
            Kind::Correction | Kind::Rule => 1.5,
            Kind::Preference => 1.0,
            Kind::Procedure | Kind::Person => 0.5,
            Kind::App | Kind::Site => 0.25,
            Kind::Episode => 0.0,
        }
    }
}

/// One remembered thing. Times are seconds since the Unix epoch.
#[derive(Clone, Debug, PartialEq)]
pub struct MemoryEntry {
    pub id: u64,
    pub kind: Kind,
    pub text: String,
    pub tags: Vec<String>,
    pub created: u64,
    pub last_used: u64,
    pub uses: u64,
}

/// The memory store: all entries in memory, saved to one JSON file.
pub struct Memory {
    folder: PathBuf,
    entries: Vec<MemoryEntry>,
    next_id: u64,
    /// switched off by the person: nothing is recalled or stored
    paused: bool,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn tidy(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The words that make a memory itself, for telling "the same thing again"
/// from a new thing: case, spacing and end punctuation do not matter, nor
/// does the "(before, it wrongly did: ...)" a correction carries, nor a
/// leading "no," / "remember that" the person happened to say it with.
fn memory_key(text: &str) -> String {
    let mut t = tidy(text).to_lowercase();
    if let Some(at) = t.find(" (before, it wrongly did:") {
        t.truncate(at);
    }
    for pre in ["remember that ", "remember ", "no, ", "nope, ", "لا، ", "افتكر ان ", "افتكر "] {
        if let Some(rest) = t.strip_prefix(pre) {
            t = rest.to_string();
            break;
        }
    }
    t.trim_end_matches(['.', '!', '?', '؟', ' ']).to_string()
}
fn same_memory(a: &str, b: &str) -> bool {
    !memory_key(a).is_empty() && memory_key(a) == memory_key(b)
}

fn cut(s: &str, most: usize) -> String {
    if s.chars().count() <= most {
        s.to_string()
    } else {
        s.chars().take(most).collect::<String>().trim_end().to_string()
    }
}

/// True when the text looks like it carries a secret. Deliberately strict:
/// even "never ask for my password" is refused, so a real secret can never
/// slip in phrased as a rule.
pub fn looks_secret(text: &str) -> bool {
    let low = text.to_lowercase();
    const WORDS: [&str; 24] = [
        "password", "passwd", "passcode", "passphrase", "secret", "token",
        "api key", "api_key", "apikey", "private key", "access key",
        "auth key", "bearer ", "credential", "pin is", "pin:", "pin code",
        "كلمة السر", "كلمة المرور", "الباسورد", "الرقم السري",
        "المفتاح السري", "كود سري", "رمز سري",
    ];
    if WORDS.iter().any(|w| low.contains(w)) {
        return true;
    }
    // Well-known key shapes, wherever they appear.
    const PREFIXES: [&str; 9] = [
        "sk-", "ghp_", "gho_", "github_pat_", "akia", "xoxb-", "xoxp-",
        "-----begin", "eyj",
    ];
    for word in low.split(|c: char| c.is_whitespace() || c == '"' || c == '\'') {
        let word = word.trim_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '_' && c != '.');
        if PREFIXES.iter().any(|p| word.starts_with(p)) && word.len() >= 12 {
            return true;
        }
        // A long unbroken mix of letters and digits is a key, not a word.
        // (Plain long words and plain long numbers stay allowed.)
        if word.len() >= 24
            && word.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
            && word.chars().any(|c| c.is_ascii_digit())
            && word.chars().any(|c| c.is_ascii_alphabetic())
        {
            return true;
        }
    }
    // Card-like runs of digits, with or without spaces/dashes between groups.
    let digits: String = text.chars().filter(|c| c.is_ascii_digit()).collect();
    let only_card_chars = text.chars().all(|c| c.is_ascii_digit() || c == ' ' || c == '-');
    only_card_chars && (13..=19).contains(&digits.len())
}

const STOP: [&str; 28] = [
    "the", "a", "an", "and", "or", "to", "of", "in", "on", "for", "with",
    "please", "i", "you", "my", "me", "it", "this", "that", "is", "are",
    "do", "don", "t", "من", "في", "على", "إلى",
];

fn words(s: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    // Arabic forms (ة/ه, ى/ي, diacritics, digits) meet in the middle, so a
    // rule learned from one phrasing is recalled by another.
    for w in crate::words::normalize_arabic(&s.to_lowercase()).split(|c: char| !c.is_alphanumeric()) {
        if w.chars().count() >= 2 && !STOP.contains(&w) && !out.iter().any(|x| x == w) {
            out.push(w.to_string());
        }
    }
    out
}

/// Same word, or one is a long enough beginning of the other
/// ("browser" / "browsers", "firefox" / "firefo").
fn same_word(a: &str, b: &str) -> bool {
    a == b
        || (a.chars().count() >= 4 && b.starts_with(a))
        || (b.chars().count() >= 4 && a.starts_with(b))
}


/// FNV-1a over a canonical rendering of the entries: enough to notice a
/// torn or tampered file, no dependency needed.
fn checksum(entries: &[MemoryEntry], next_id: u64) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |bytes: &[u8]| {
        for b in bytes {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    feed(next_id.to_string().as_bytes());
    for e in entries {
        feed(format!("\n{}|{}|{}|{}|{}|{}|{}", e.id, e.kind.as_str(), e.text,
                     e.tags.join(","), e.created, e.last_used, e.uses).as_bytes());
    }
    format!("{h:016x}")
}

/// Parse and sanitize one memory file body (any schema version we know).
/// Broken entries are dropped, secrets never resurrect, a checksum
/// mismatch (when present) rejects the whole body so the caller can
/// fall back to a backup.
fn parse(raw: &str) -> Result<(Vec<MemoryEntry>, u64, bool), String> {
    let v: Value = serde_json::from_str(raw).map_err(|e| format!("not readable memory: {e}"))?;
    if !v.is_object() {
        return Err("memory file is not an object".into());
    }
    if v["version"].as_u64().unwrap_or(1) > SCHEMA_VERSION {
        return Err("memory file is from a newer Swooplet".into());
    }
    let mut entries: Vec<MemoryEntry> = Vec::new();
    let mut next_id = v["next_id"].as_u64().unwrap_or(1).max(1);
    if let Some(list) = v["memories"].as_array() {
        for item in list {
            let (Some(id), Some(kind), Some(text)) = (
                item["id"].as_u64(),
                item["kind"].as_str().and_then(Kind::parse),
                item["text"].as_str(),
            ) else { continue };
            let text = cut(&tidy(text), MAX_TEXT_CHARS);
            if text.is_empty() || looks_secret(&text) || entries.iter().any(|e| e.id == id) {
                continue;
            }
            let mut tags: Vec<String> = Vec::new();
            if let Some(a) = item["tags"].as_array() {
                for t in a.iter().filter_map(|t| t.as_str()) {
                    let t = cut(&tidy(t).to_lowercase(), 40);
                    if !t.is_empty() && !looks_secret(&t) && !tags.contains(&t) && tags.len() < MAX_TAGS {
                        tags.push(t);
                    }
                }
            }
            entries.push(MemoryEntry {
                id, kind, text, tags,
                created: item["created"].as_u64().unwrap_or(0),
                last_used: item["last_used"].as_u64().unwrap_or(0),
                uses: item["uses"].as_u64().unwrap_or(0),
            });
            next_id = next_id.max(id + 1);
            if entries.len() >= MAX_ENTRIES { break; }
        }
    }
    if let Some(want) = v["checksum"].as_str() {
        if want != checksum(&entries, next_id) {
            return Err("memory checksum mismatch".into());
        }
    }
    // One thing remembered twice is one memory: merge duplicates an
    // older build stored, whatever kind they were filed under.
    let mut kept: Vec<MemoryEntry> = Vec::new();
    for e in entries {
        if let Some(old) = kept.iter_mut().find(|k| same_memory(&k.text, &e.text)) {
            for tag in e.tags {
                if !old.tags.contains(&tag) && old.tags.len() < MAX_TAGS { old.tags.push(tag); }
            }
            old.uses += e.uses;
            old.last_used = old.last_used.max(e.last_used);
            old.created = old.created.min(e.created);
        } else { kept.push(e); }
    }
    Ok((kept, next_id, v["paused"].as_bool().unwrap_or(false)))
}

/// Cross-process write lock: a create-new lock file, spun on briefly,
/// broken when stale, and given up on (proceeding unlocked) rather than
/// ever blocking or crashing memory.
struct FileLock { path: PathBuf, held: bool }
impl FileLock {
    fn acquire(folder: &Path) -> FileLock {
        let path = folder.join(".memory.lock");
        for _ in 0..500 {
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut f) => {
                    use std::io::Write;
                    let _ = writeln!(f, "{}", std::process::id());
                    return FileLock { path, held: true };
                }
                Err(_) => {
                    let stale = std::fs::metadata(&path)
                        .and_then(|m| m.modified())
                        .map(|t| t.elapsed().map(|d| d.as_secs() > 15).unwrap_or(false))
                        .unwrap_or(false);
                    if stale { let _ = std::fs::remove_file(&path); continue; }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            }
        }
        eprintln!("swooplet memory: write lock busy, saving without it");
        FileLock { path, held: false }
    }
}
impl Drop for FileLock {
    fn drop(&mut self) {
        if self.held { let _ = std::fs::remove_file(&self.path); }
    }
}

impl Memory {
    /// Open (creating if needed) the memory folder and load what is
    /// there. On by default: a fresh folder just works, and a corrupt
    /// or truncated file is quarantined with the latest good backup
    /// restored instead of memory silently turning off. Only a folder
    /// that cannot be created is an error.
    pub fn open(folder: &Path) -> Result<Memory, String> {
        std::fs::create_dir_all(folder)
            .map_err(|e| format!("cannot make the memory folder {}: {e}", folder.display()))?;
        let mut memory = Memory { folder: folder.to_path_buf(), entries: Vec::new(), next_id: 1, paused: false };
        let path = memory.path();
        match std::fs::read_to_string(&path) {
            Ok(raw) if !raw.trim().is_empty() => match parse(&raw) {
                Ok((entries, next_id, paused)) => {
                    memory.entries = entries;
                    memory.next_id = next_id;
                    memory.paused = paused;
                    // Migrate an old plain (v1, no checksum) file in place.
                    if !raw.contains("\"checksum\"") {
                        let _lock = FileLock::acquire(folder);
                        let _ = memory.save();
                    }
                    return Ok(memory);
                }
                Err(e) => {
                    eprintln!("swooplet memory: {} is corrupt ({e}); recovering", path.display());
                    let quarantine = folder.join(format!(
                        "{FILE_NAME}.corrupt-{}-{}", now(), std::process::id()));
                    let _ = std::fs::rename(&path, &quarantine);
                }
            },
            Ok(_) => {} // empty file: fresh, or truncated to nothing; backups below decide
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => eprintln!("swooplet memory: cannot read {}: {e}; recovering", path.display()),
        }
        // Main file missing/corrupt/empty: restore the latest good backup.
        for n in 1..=BACKUPS_KEPT {
            let bak = folder.join(format!("{FILE_NAME}.bak{n}"));
            if let Ok(raw) = std::fs::read_to_string(&bak) {
                if let Ok((entries, next_id, paused)) = parse(&raw) {
                    eprintln!("swooplet memory: restored {} memories from {}", entries.len(), bak.display());
                    memory.entries = entries;
                    memory.next_id = next_id;
                    memory.paused = paused;
                    let _lock = FileLock::acquire(folder);
                    let _ = memory.save();
                    return Ok(memory);
                }
            }
        }
        Ok(memory) // nothing good to restore: start empty, memory stays on
    }

    /// Re-read the file under the write lock so two processes (or
    /// threads with their own handle) remembering at once merge
    /// instead of overwriting each other. Best effort: an unreadable
    /// file keeps the in-memory state, which the next save rewrites.
    fn reload(&mut self) {
        if let Ok(raw) = std::fs::read_to_string(self.path()) {
            if !raw.trim().is_empty() {
                if let Ok((entries, next_id, paused)) = parse(&raw) {
                    self.entries = entries;
                    self.next_id = next_id;
                    self.paused = paused;
                }
            }
        }
    }

    /// The file the memories live in (for showing in Settings).
    pub fn path(&self) -> PathBuf {
        self.folder.join(FILE_NAME)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Every memory, oldest first. For a Settings list.
    pub fn list(&self) -> &[MemoryEntry] {
        &self.entries
    }

    /// Paused by the person: [`Memory::recall`] says nothing and nothing
    /// new is stored until it is switched back on.
    pub fn paused(&self) -> bool {
        self.paused
    }

    pub fn set_paused(&mut self, paused: bool) -> Result<(), String> {
        if self.paused == paused {
            return Ok(());
        }
        self.paused = paused;
        if let Err(e) = self.save() {
            self.paused = !paused;
            return Err(e);
        }
        Ok(())
    }

    /// Change one memory. False when there was no such id. The same
    /// secret rule as [`Memory::remember`] applies.
    pub fn edit(&mut self, id: u64, kind: Kind, text: &str, tags: &[&str]) -> Result<bool, String> {
        let text = cut(&tidy(text), MAX_TEXT_CHARS);
        if text.is_empty() {
            return Err("a memory cannot be empty".to_string());
        }
        if looks_secret(&text) || tags.iter().any(|t| looks_secret(t)) {
            return Err("that looks like a secret, so it was not saved".to_string());
        }
        if self.entries.iter().any(|e| e.id != id && same_memory(&e.text, &text)) {
            return Err("that is already remembered".to_string());
        }
        let mut clean_tags: Vec<String> = Vec::new();
        for tag in tags {
            let tag = cut(&tidy(tag).to_lowercase(), 40);
            if !tag.is_empty() && !clean_tags.contains(&tag) && clean_tags.len() < MAX_TAGS {
                clean_tags.push(tag);
            }
        }
        let before = self.entries.clone();
        let Some(e) = self.entries.iter_mut().find(|e| e.id == id) else {
            return Ok(false);
        };
        e.kind = kind;
        e.text = text;
        e.tags = clean_tags;
        e.last_used = now();
        if let Err(err) = self.save() {
            self.entries = before;
            return Err(err);
        }
        Ok(true)
    }

    /// Forget everything at once. The pause choice stays as it is.
    pub fn clear(&mut self) -> Result<(), String> {
        let before = std::mem::take(&mut self.entries);
        if let Err(e) = self.save() {
            self.entries = before;
            return Err(e);
        }
        Ok(())
    }

    /// All of it as one JSON document, the same shape as the file, for
    /// exporting or for showing on the phone.
    pub fn snapshot(&self) -> Value {
        json!({
            "paused": self.paused,
            "memories": self.entries.iter().map(|e| json!({
                "id": e.id,
                "kind": e.kind.as_str(),
                "text": e.text,
                "tags": e.tags,
                "created": e.created,
                "last_used": e.last_used,
                "uses": e.uses,
            })).collect::<Vec<_>>(),
        })
    }

    /// The export file's contents.
    pub fn export_json(&self) -> String {
        let mut v = self.snapshot();
        v["version"] = json!(1);
        serde_json::to_string_pretty(&v).unwrap_or_default()
    }

    /// Remember one thing. Returns its id. Remembering the same thing
    /// again (same words, any kind) merges tags and counts as a use
    /// instead of duplicating.
    /// Text that looks like a secret is refused.
    pub fn remember(&mut self, kind: Kind, text: &str, tags: &[&str]) -> Result<u64, String> {
        if self.paused {
            return Err("Memory is paused, so that was not remembered. Switch it back on in Settings".to_string());
        }
        let text = cut(&tidy(text), MAX_TEXT_CHARS);
        if text.is_empty() {
            return Err("nothing to remember".to_string());
        }
        if looks_secret(&text) || tags.iter().any(|t| looks_secret(t)) {
            return Err("that looks like a secret, so it was not remembered".to_string());
        }
        let mut clean_tags: Vec<String> = Vec::new();
        for tag in tags {
            let tag = cut(&tidy(tag).to_lowercase(), 40);
            if !tag.is_empty() && !clean_tags.contains(&tag) && clean_tags.len() < MAX_TAGS {
                clean_tags.push(tag);
            }
        }
        let _lock = FileLock::acquire(&self.folder);
        self.reload();
        let before = self.entries.clone();
        let at = now();
        let id = if let Some(old) = self
            .entries
            .iter_mut()
            .find(|e| same_memory(&e.text, &text))
        {
            for tag in clean_tags {
                if !old.tags.contains(&tag) && old.tags.len() < MAX_TAGS {
                    old.tags.push(tag);
                }
            }
            old.uses += 1;
            old.last_used = at;
            old.id
        } else {
            let id = self.next_id;
            self.next_id += 1;
            self.entries.push(MemoryEntry {
                id,
                kind,
                text,
                tags: clean_tags,
                created: at,
                last_used: at,
                uses: 0,
            });
            id
        };
        // Keep the store bounded: drop the least used, oldest, least
        // standing memories first.
        while self.entries.len() > MAX_ENTRIES {
            let worst = self
                .entries
                .iter()
                .enumerate()
                .min_by_key(|(_, e)| (e.kind.standing(), e.uses, e.last_used))
                .map(|(i, _)| i)
                .unwrap_or(0);
            self.entries.remove(worst);
        }
        if let Err(e) = self.save() {
            self.entries = before;
            return Err(e);
        }
        Ok(id)
    }

    /// Forget one memory by id. False when there was no such id.
    pub fn forget(&mut self, id: u64) -> Result<bool, String> {
        let _lock = FileLock::acquire(&self.folder);
        self.reload();
        let before = self.entries.clone();
        self.entries.retain(|e| e.id != id);
        if self.entries.len() == before.len() {
            return Ok(false);
        }
        if let Err(e) = self.save() {
            self.entries = before;
            return Err(e);
        }
        Ok(true)
    }

    /// The memories that matter for `query`, as a short block of text of at
    /// most `max_chars` characters (empty when nothing is worth saying).
    /// Ranked by tag and word overlap, then kind, recency and past use.
    /// Included memories count as used. Pass [`DEFAULT_RECALL_CHARS`] for
    /// the usual planner-sized block.
    pub fn recall(&mut self, query: &str, max_chars: usize) -> String {
        if self.paused || max_chars == 0 || self.entries.is_empty() {
            return String::new();
        }
        let asked = words(query);
        let at = now();
        let mut ranked: Vec<(f64, usize)> = Vec::new();
        for (i, e) in self.entries.iter().enumerate() {
            let mut overlap = 0.0;
            for tag in &e.tags {
                if words(tag).iter().any(|t| asked.iter().any(|q| same_word(q, t))) {
                    overlap += 4.0;
                }
            }
            for w in words(&e.text) {
                if asked.iter().any(|q| same_word(q, &w)) {
                    overlap += 2.0;
                }
            }
            if asked.iter().any(|q| q == e.kind.as_str()) {
                overlap += 1.0;
            }
            if !asked.is_empty() && overlap == 0.0 && !e.kind.standing() {
                continue;
            }
            let age_days = at.saturating_sub(e.last_used.max(e.created)) as f64 / 86_400.0;
            // Failure lessons are useful when the query touches them, but must
            // not crowd out the person's actual rules/preferences forever:
            // they rank below an equally relevant normal memory.
            let failure_penalty = if e.text.contains("it failed:") { 0.9 } else { 0.0 };
            let score = overlap
                + e.kind.weight()
                - failure_penalty
                + 2.0 / (1.0 + age_days / 30.0)
                + (e.uses as f64).ln_1p() * 0.5;
            ranked.push((score, i));
        }
        ranked.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(self.entries[b.1].last_used.cmp(&self.entries[a.1].last_used))
                .then(self.entries[a.1].id.cmp(&self.entries[b.1].id))
        });

        let head = "Remembered from before (follow corrections and rules):";
        if head.chars().count() >= max_chars {
            return String::new();
        }
        let mut block = head.to_string();
        let mut used: Vec<usize> = Vec::new();
        let mut failures_used = 0usize;
        for (_, i) in ranked {
            let e = &self.entries[i];
            if e.text.contains("it failed:") {
                if failures_used >= 2 {
                    continue; // standing rules/preferences and fresh procedures win
                }
                failures_used += 1;
            }
            let line = format!("\n- [{}] {}", e.kind.as_str(), e.text);
            if block.chars().count() + line.chars().count() <= max_chars {
                block.push_str(&line);
                used.push(i);
            } else if used.is_empty() {
                // Even the best memory does not fit whole: say as much of
                // it as fits rather than nothing.
                let room = max_chars - block.chars().count();
                if room > 12 {
                    block.push_str(&cut(&line, room - 1));
                    block.push('…');
                    used.push(i);
                }
                break;
            }
            // Otherwise skip it and let a shorter memory fill the space.
        }
        if used.is_empty() {
            return String::new();
        }
        let used_ids: Vec<u64> = used.iter().map(|&i| self.entries[i].id).collect();
        {
            let _lock = FileLock::acquire(&self.folder);
            self.reload();
            for e in self.entries.iter_mut().filter(|e| used_ids.contains(&e.id)) {
                e.uses += 1;
                e.last_used = at;
            }
            let _ = self.save(); // use counts are nice to keep, never vital
        }
        block
    }

    /// Learn on its own, with no "remember that" needed. `said` is what
    /// the person said, `did` is what Swooplet had just done (may be
    /// empty). A correction ("no, use Firefox", "always ask first",
    /// "لا، مش كده") is stored as a [`Kind::Correction`], a plain
    /// preference ("I prefer the main display") as a
    /// [`Kind::Preference`], and its id is returned; anything else
    /// stores nothing and `None` comes back. The same correction said
    /// again merges into the one entry, even when what it wrongly did
    /// before was different. A secret is quietly dropped, never stored.
    pub fn learn_from_correction(&mut self, said: &str, did: &str) -> Result<Option<u64>, String> {
        let said = tidy(said);
        let kind = if sounds_like_correction(&said) {
            Kind::Correction
        } else if sounds_like_preference(&said) {
            Kind::Preference
        } else {
            return Ok(None);
        };
        // Not a lesson: a stop phrase, a bare yes/no, or a question.
        let low = said.to_lowercase();
        let words = said.split_whitespace().count();
        let arabic = said.chars().any(|c| ('\u{600}'..='\u{6ff}').contains(&c));
        if self.paused
            || said.is_empty()
            || said.ends_with('?')
            || said.ends_with('؟')
            || words < if arabic { 2 } else { 3 }
            || ["never mind", "no wait", "forget it", "stop", "cancel", "no", "yes", "لا", "خلاص"]
                .iter()
                .any(|stop| low.trim_end_matches(['.', '!']) == *stop)
        {
            return Ok(None);
        }
        // Already known: one entry, and saying it again is just a use.
        if let Some((id, kind, text)) = self
            .entries
            .iter()
            .find(|e| same_memory(&e.text, &said))
            .map(|e| (e.id, e.kind, e.text.clone()))
        {
            return Ok(Some(self.remember(kind, &text, &[]).unwrap_or(id)));
        }
        let did = tidy(did);
        let text = if did.is_empty() || kind == Kind::Preference {
            said.clone()
        } else {
            format!("{said} (before, it wrongly did: {})", cut(&did, 160))
        };
        match self.remember(kind, &text, &[]) {
            Ok(id) => Ok(Some(id)),
            Err(e) if e.contains("secret") => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Learn from a failure so the same failure is not repeated
    /// (the Freefall/MiniSkydive "Computer Memory" loop): what was
    /// asked, why it failed, and a concrete next-time hint, stored as
    /// a standing correction the planner recalls before retrying.
    /// Repeating the identical failure merges and counts as a use.
    pub fn learn_from_failure(&mut self, said: &str, why: &str, did: &[String]) -> Result<Option<u64>, String> {
        let (said, why) = (tidy(said), tidy(why));
        if said.is_empty() || why.is_empty() {
            return Ok(None);
        }
        let low = format!("{} {}", said.to_lowercase(), why.to_lowercase());
        let hint = if low.contains("captcha") {
            "stop and tell the person a captcha is in the way with a Continue option; never solve or bypass it; after they clear it, resume the same task at its checkpoint"
        } else if low.contains("waiting for the person") || low.contains("blocked") || low.contains("in the way") || low.contains("options:") {
            "stop with the exact blocker, keep the plan checkpoint, wait for the person's choice, and resume the remaining steps only"
        } else if low.contains("whatsapp") || low.contains("chat") {
            "switch to the existing WhatsApp window or tab first, verify the chat name, and only then type; do not open a new browser window"
        } else if low.contains("http") || low.contains("website") || low.contains("site")
            || low.contains(".com") || low.contains(".org") || low.contains(".net") {
            "site-open recipe: focus the existing browser window, press Ctrl+L (Cmd+L on Mac) for the address bar, type the URL, press Enter, wait for the load, then verify the page title"
        } else if ["browser", "chrome", "chromium", "tab", "window", "switch"]
            .iter().any(|w| low.contains(w)) {
            "switch to the existing browser window or tab first instead of opening a new one, and verify by the window or tab title"
        } else if low.contains("can't find") || low.contains("could not find") || low.contains("not there") {
            "look again and check the windows and tabs that are already open before giving up; verify by title and visible text, not by position"
        } else {
            "check what is already open and verify each step, instead of repeating the same attempt"
        };
        // Keep the lesson keyed by topic+hint rather than the exact wording,
        // so the same recurring failure merges (counts as a use) instead of
        // filling memory with near-duplicates.
        let mut text = format!("Lesson ({}): when asked \"{}\", it failed: {}. Next time: {hint}.",
                               topic_tags(&low).first().copied().unwrap_or("general"),
                               cut(&said, 120), cut(&why, 140));
        if !did.is_empty() {
            text.push_str(&format!(" (It had done: {})", cut(&did.join(", "), 120)));
        }
        match self.remember(Kind::Correction, &text, &topic_tags(&low)) {
            Ok(id) => Ok(Some(id)),
            Err(e) if e.contains("secret") => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Learn a proven recipe from a success, so a repeated job starts
    /// from what already worked. Only for repeatable jobs (opening,
    /// switching, sending, sites); one-off chatter stores nothing.
    pub fn learn_from_success(&mut self, said: &str, did: &[String]) -> Result<Option<u64>, String> {
        let said = tidy(said);
        let low = said.to_lowercase();
        const JOBS: [&str; 10] = ["open", "switch", "go to", "send", "play",
            "fullscreen", "full screen", "website", "site", "tab"];
        if said.is_empty() || did.is_empty() || !JOBS.iter().any(|w| low.contains(w)) {
            return Ok(None);
        }
        let text = format!("Recipe that worked for \"{}\": {}.",
                           cut(&said, 140), cut(&did.join("; "), 240));
        match self.remember(Kind::Procedure, &text, &topic_tags(&low)) {
            Ok(id) => Ok(Some(id)),
            Err(e) if e.contains("secret") => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Continuous screen learning: notice what app and window the person
    /// is using and keep a short, privacy-filtered note in memory. Runs
    /// all day while the app is open; the caller decides when the setting
    /// or pause is off. Sensitive windows (passwords, banking, sign-in,
    /// private tabs, captchas) are skipped completely; nothing else is
    /// captured beyond the app name and cleaned window title.
    pub fn learn_from_screen(&mut self, app: &str, title: &str) -> Result<Option<u64>, String> {
        if self.paused {
            return Ok(None);
        }
        let clean = |s: &str| tidy(&s.replace('\u{2014}', "-").replace('\u{2013}', "-"));
        let app = clean(app);
        let mut title = clean(title);
        if app.is_empty() && title.is_empty() {
            return Ok(None);
        }
        if app.to_lowercase().contains("swooplet") || title.to_lowercase().contains("swooplet") {
            return Ok(None);
        }
        // Strip the browser suffix so the same page is one memory.
        for suffix in [" - Google Chrome", " - Chromium", " - Brave", " - Mozilla Firefox", " - Microsoft Edge", " - Opera", " — Mozilla Firefox", " — Google Chrome"] {
            if let Some(rest) = title.strip_suffix(suffix) {
                title = rest.trim().to_string();
                break;
            }
        }
        let low = format!("{} {}", app, title).to_lowercase();
        if title.is_empty()
            || title.eq_ignore_ascii_case("about:blank")
            || title.eq_ignore_ascii_case("new tab")
            || looks_secret(&low)
            || [
                "password", "passcode", "sign in", "signin", "log in", "login", "bank",
                "checkout", "credit card", "card number", "captcha", "2fa", "two-factor",
                "verification code", "private browsing", "incognito", "inprivate",
                "authenticator", "recovery key", "crypto wallet", "seed phrase",
                "كلمة السر", "كلمه المرور", "تسجيل الدخول", "رمز التحقق", "بطاقة",
            ]
            .iter()
            .any(|w| low.contains(w))
        {
            return Ok(None);
        }
        // Keep a stable short label for the app and page. Repeated
        // observations merge through Memory::remember (uses count rises)
        // rather than filling the store with duplicates.
        let text = if app.is_empty() {
            format!("On screen: {title}")
        } else if title.is_empty() {
            format!("On screen: {app}")
        } else {
            format!("On screen: {app} - {title}")
        };
        let mut tags: Vec<String> = vec!["screen".into()];
        if let Some(a) = topic_tags(&app.to_lowercase()).first() {
            tags.push((*a).to_string());
        }
        if let Some(t) = topic_tags(&title.to_lowercase()).first() {
            if !tags.iter().any(|x| x == t) { tags.push((*t).to_string()); }
        }
        // Screen memories are episodes: useful for recall ("what was I
        // looking at?") but never standing instructions.
        let tag_refs: Vec<&str> = tags.iter().map(String::as_str).collect();
        let id = self.remember(Kind::Episode, &text, &tag_refs)?;
        Ok(Some(id))
    }

    /// Atomic save: rotate the current good file into the backups,
    /// write a unique temp file beside it, fsync, rename over, fsync
    /// the folder. A crash anywhere leaves either the old or the new
    /// complete file, plus backups. Callers hold the write lock.
    fn save(&self) -> Result<(), String> {
        let v = json!({
            "version": SCHEMA_VERSION,
            "next_id": self.next_id,
            "paused": self.paused,
            "checksum": checksum(&self.entries, self.next_id),
            "memories": self.entries.iter().map(|e| json!({
                "id": e.id,
                "kind": e.kind.as_str(),
                "text": e.text,
                "tags": e.tags,
                "created": e.created,
                "last_used": e.last_used,
                "uses": e.uses,
            })).collect::<Vec<_>>(),
        });
        let body = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
        // Rotate backups, but only from a main file that still parses,
        // so a corrupt main can never evict a good backup.
        if let Ok(raw) = std::fs::read_to_string(self.path()) {
            if parse(&raw).is_ok() {
                for n in (1..BACKUPS_KEPT).rev() {
                    let _ = std::fs::rename(
                        self.folder.join(format!("{FILE_NAME}.bak{n}")),
                        self.folder.join(format!("{FILE_NAME}.bak{}", n + 1)));
                }
                let _ = std::fs::copy(self.path(), self.folder.join(format!("{FILE_NAME}.bak1")));
            }
        }
        use std::sync::atomic::{AtomicU64, Ordering};
        static TMP: AtomicU64 = AtomicU64::new(0);
        let tmp = self.folder.join(format!(
            ".{FILE_NAME}.tmp-{}-{}", std::process::id(), TMP.fetch_add(1, Ordering::Relaxed)));
        let write = (|| -> std::io::Result<()> {
            use std::io::Write;
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(body.as_bytes())?;
            f.sync_all()?;
            drop(f);
            std::fs::rename(&tmp, self.path())?;
            #[cfg(unix)]
            std::fs::File::open(&self.folder)?.sync_all()?;
            Ok(())
        })();
        if let Err(e) = write {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("cannot save memory in {}: {e}", self.folder.display()));
        }
        Ok(())
    }
}

/// Tags for the topics a request touches, so recall finds the lesson
/// even when the next request is phrased differently.
fn topic_tags(low: &str) -> Vec<&'static str> {
    const TOPICS: [&str; 26] = ["whatsapp", "chromium", "chrome", "browser",
        "youtube", "telegram", "tab", "window", "website", "site", "chat", "fullscreen",
        "dialog", "prompt", "blocked", "blocker", "captcha", "age gate", "cookie",
        "continue", "resume", "plan", "step", "memory", "context", "long"];
    TOPICS.iter().copied().filter(|t| low.contains(t)).collect()
}

fn sounds_like_correction(said: &str) -> bool {
    let low = format!(" {} ", said.to_lowercase());
    const CUES: [&str; 34] = [
        " no ", " no,", " nope", " not that", " wrong", " instead",
        " always ", " never ", " don't ", " do not ", " remember ",
        " from now on", " i said ", " i meant ", " use the other",
        " i prefer ", " i like ", " my favorite", " my favourite",
        "لا،", " لا ", "مش كده", "غلط", "بدل ", "دايما", "دائماً",
        "أبداً", "ابدا", "افتكر", "تذكر", "بحب", "بفضل", "المفضل", "أفضل",
    ];
    CUES.iter().any(|c| low.contains(c))
}

fn sounds_like_preference(said: &str) -> bool {
    let low = format!(" {} ", said.to_lowercase());
    const CUES: [&str; 13] = [
        " i prefer ", " i like ", " i don't like ", " i do not like ",
        " i hate ", " my favourite ", " my favorite ",
        " please always ", "بحب ", "ما بحبش ", "بفضل ", "أفضل ", "المفضل ",
    ];
    CUES.iter().any(|c| low.contains(c))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn folder(name: &str) -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir()
            .join(format!("swooplet-memory-test-{}-{name}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn recall_ranks_tags_and_words_first() {
        let dir = folder("ranking");
        let mut m = Memory::open(&dir).unwrap();
        m.remember(Kind::Episode, "Opened Chrome for the news yesterday", &["browser"]).unwrap();
        let firefox = m
            .remember(Kind::Rule, "Use Firefox as the browser", &["browser", "firefox"])
            .unwrap();
        m.remember(Kind::Preference, "Likes tea without sugar", &["drink"]).unwrap();

        let block = m.recall("open the browser and search", DEFAULT_RECALL_CHARS);
        let firefox_at = block.find("Firefox").expect("firefox recalled");
        let chrome_at = block.find("Chrome").expect("chrome recalled");
        assert!(firefox_at < chrome_at, "best match first:\n{block}");
        assert!(block.starts_with("Remembered from before"));
        // Recalling counts as a use.
        assert_eq!(m.list().iter().find(|e| e.id == firefox).unwrap().uses, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn standing_rules_recall_without_a_match_but_episodes_do_not() {
        let dir = folder("standing");
        let mut m = Memory::open(&dir).unwrap();
        m.remember(Kind::Rule, "Always ask before sending email", &[]).unwrap();
        m.remember(Kind::Episode, "Sent the report on Tuesday", &[]).unwrap();
        let block = m.recall("play some music", DEFAULT_RECALL_CHARS);
        assert!(block.contains("Always ask"), "{block}");
        assert!(!block.contains("Tuesday"), "{block}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn forget_removes_and_reports() {
        let dir = folder("forget");
        let mut m = Memory::open(&dir).unwrap();
        let id = m.remember(Kind::Person, "Mesut likes short answers", &["mesut"]).unwrap();
        assert!(m.forget(id).unwrap());
        assert!(!m.forget(id).unwrap());
        assert!(m.is_empty());
        assert_eq!(m.recall("mesut", DEFAULT_RECALL_CHARS), "");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn secrets_are_rejected() {
        let dir = folder("secrets");
        let mut m = Memory::open(&dir).unwrap();
        for text in [
            "the wifi password is hunter2",
            "use token abc123 for the site",
            "api key: xyz",
            "كلمة السر هي 1234",
            "الباسورد بتاعي سر",
            "key sk-1234567890abcdefghij",
            "4111 1111 1111 1111",
        ] {
            assert!(m.remember(Kind::Rule, text, &[]).is_err(), "accepted: {text}");
        }
        assert!(m.is_empty());
        // Ordinary long words and numbers are fine.
        assert!(m.remember(Kind::App, "LibreOffice Writer is installed", &[]).is_ok());
        assert!(m.remember(Kind::Episode, "Ordered 123456789012 things", &[]).is_ok());
        let saved = std::fs::read_to_string(m.path()).unwrap();
        assert!(!saved.contains("hunter2"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn memories_survive_reopen() {
        let dir = folder("persist");
        let id = {
            let mut m = Memory::open(&dir).unwrap();
            let id = m
                .remember(Kind::Procedure, "Invoices: open Files, then the Invoices folder", &["invoice"])
                .unwrap();
            let _ = m.recall("find an invoice", DEFAULT_RECALL_CHARS);
            id
        };
        let mut m = Memory::open(&dir).unwrap();
        assert_eq!(m.len(), 1);
        let e = &m.list()[0];
        assert_eq!(e.id, id);
        assert_eq!(e.kind, Kind::Procedure);
        assert_eq!(e.tags, vec!["invoice".to_string()]);
        assert_eq!(e.uses, 1);
        assert!(e.created > 0 && e.last_used >= e.created);
        // Ids keep climbing after a reopen, never reuse a forgotten one.
        assert!(m.forget(id).unwrap());
        let next = m.remember(Kind::Rule, "Ask before deleting files", &[]).unwrap();
        assert!(next > id);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failure_lessons_do_not_crowd_out_rules_and_arabic_recalls() {
        let dir = folder("failcap");
        let mut m = Memory::open(&dir).unwrap();
        for i in 0..6 {
            m.remember(Kind::Correction, &format!("Lesson (browser {i}): when asked \"open tab\", it failed: can't find. Next time: check the tab"), &["browser"]).unwrap();
        }
        m.remember(Kind::Rule, "Use the blue Chromium window for WhatsApp", &["whatsapp"]).unwrap();
        let block = m.recall("open browser tab", DEFAULT_RECALL_CHARS);
        assert!(block.contains("blue Chromium"), "standing rule must survive:\n{block}");
        assert!(block.matches("it failed:").count() <= 2, "failure lessons capped:\n{block}");
        // Arabic normalization: ة/ه and diacritics meet
        m.remember(Kind::Correction, "استخدم كروم في الشاشة الرئيسية", &["كروم"]).unwrap();
        let ar = m.recall("افتح كروم على الشاشه الرئيسيه", DEFAULT_RECALL_CHARS);
        assert!(ar.contains("كروم"), "{ar}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recall_respects_the_budget() {
        let dir = folder("budget");
        let mut m = Memory::open(&dir).unwrap();
        for i in 0..30 {
            m.remember(
                Kind::Rule,
                &format!("Rule number {i} about the browser and quite a lot of other words to fill space up"),
                &["browser"],
            )
            .unwrap();
        }
        for most in [1200, 300, 120, 60] {
            let block = m.recall("browser", most);
            assert!(block.chars().count() <= most, "{most}: {} chars", block.chars().count());
        }
        assert!(!m.recall("browser", 300).is_empty());
        assert_eq!(m.recall("browser", 0), "");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn learning_from_corrections() {
        let dir = folder("correction");
        let mut m = Memory::open(&dir).unwrap();
        assert_eq!(m.learn_from_correction("open the browser", "").unwrap(), None);
        let id = m
            .learn_from_correction("no, use Firefox instead", "opened Chrome")
            .unwrap()
            .expect("correction stored");
        let e = m.list().iter().find(|e| e.id == id).unwrap();
        assert_eq!(e.kind, Kind::Correction);
        assert!(e.text.contains("Firefox") && e.text.contains("Chrome"), "{}", e.text);
        assert!(m.learn_from_correction("لا، مش كده، افتح فايرفوكس", "").unwrap().is_some());
        // The same correction again, after a different mistake, is the
        // same one memory, not a second copy.
        let again = m
            .learn_from_correction("No, use Firefox instead.", "opened Safari")
            .unwrap()
            .expect("correction recognised again");
        assert_eq!(again, id);
        assert_eq!(m.list().iter().filter(|e| e.text.contains("Firefox")).count(), 1);
        // A plain preference is learned with no "remember that" either,
        // and saying it again does not duplicate it.
        let pref = m.learn_from_correction("I prefer the main display", "").unwrap().expect("preference stored");
        assert_eq!(m.learn_from_correction("i prefer the main display.", "").unwrap(), Some(pref));
        assert_eq!(m.list().iter().filter(|e| e.text.to_lowercase().contains("main display")).count(), 1);
        // Stop phrases and questions are not lessons.
        assert_eq!(m.learn_from_correction("never mind", "").unwrap(), None);
        assert_eq!(m.learn_from_correction("no", "").unwrap(), None);
        assert_eq!(m.learn_from_correction("why do you always do that?", "").unwrap(), None);
        // A correction carrying a secret stores nothing and does not fail.
        let before = m.len();
        assert_eq!(m.learn_from_correction("no, the password is hunter2", "").unwrap(), None);
        assert_eq!(m.len(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pause_stops_recall_and_storing_and_survives_reopen() {
        let dir = folder("paused");
        let mut m = Memory::open(&dir).unwrap();
        m.remember(Kind::Rule, "Use Firefox as the browser", &["browser"]).unwrap();
        m.set_paused(true).unwrap();
        assert!(m.paused());
        assert_eq!(m.recall("open the browser", DEFAULT_RECALL_CHARS), "");
        assert!(m.remember(Kind::Rule, "Ask before deleting", &[]).is_err());
        assert_eq!(m.learn_from_correction("no, use Firefox instead", "").unwrap(), None);
        assert_eq!(m.len(), 1, "nothing new was stored while paused");
        // editing and forgetting still work while paused: it is the
        // person's own list either way
        let id = m.list()[0].id;
        assert!(m.edit(id, Kind::Rule, "Use Firefox, always", &["browser"]).unwrap());
        drop(m);
        let mut m = Memory::open(&dir).unwrap();
        assert!(m.paused(), "the pause choice is kept in the file");
        m.set_paused(false).unwrap();
        assert!(m.recall("browser", DEFAULT_RECALL_CHARS).contains("Firefox"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn edit_changes_one_memory_and_keeps_the_rules() {
        let dir = folder("edit");
        let mut m = Memory::open(&dir).unwrap();
        let id = m.remember(Kind::Preference, "Answers in Arabic", &["language"]).unwrap();
        m.remember(Kind::Rule, "Ask before sending email", &[]).unwrap();
        assert!(m.edit(id, Kind::Preference, "Answers in Egyptian Arabic", &["language", "arabic"]).unwrap());
        let e = m.list().iter().find(|e| e.id == id).unwrap();
        assert_eq!(e.text, "Answers in Egyptian Arabic");
        assert_eq!(e.tags.len(), 2);
        assert!(!m.edit(9999, Kind::Rule, "nothing", &[]).unwrap(), "no such id");
        assert!(m.edit(id, Kind::Rule, "the password is hunter2", &[]).is_err(), "secrets stay out");
        assert!(m.edit(id, Kind::Rule, "ask before sending email", &[]).is_err(), "no duplicates by editing");
        assert!(m.edit(id, Kind::Preference, "  ", &[]).is_err(), "not empty");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_and_clear() {
        let dir = folder("export");
        let mut m = Memory::open(&dir).unwrap();
        m.remember(Kind::Person, "Mesut likes short answers", &["mesut"]).unwrap();
        let v: Value = serde_json::from_str(&m.export_json()).unwrap();
        assert_eq!(v["version"], 1);
        assert_eq!(v["paused"], false);
        assert_eq!(v["memories"][0]["kind"], "person");
        assert_eq!(v["memories"][0]["text"], "Mesut likes short answers");
        m.clear().unwrap();
        assert!(m.is_empty());
        drop(m);
        assert!(Memory::open(&dir).unwrap().is_empty(), "clearing is saved");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fresh_install_is_on_and_a_corrupt_file_is_moved_aside() {
        let dir = folder("corrupt");
        let m = Memory::open(&dir).unwrap();
        assert!(!m.paused(), "memory is on by default");
        drop(m);
        std::fs::write(dir.join(FILE_NAME), "{not json, truncated").unwrap();
        let mut m = Memory::open(&dir).unwrap();
        assert!(m.is_empty() && !m.paused());
        // the damaged file is kept, not overwritten
        let kept: Vec<_> = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains("corrupt")).collect();
        assert_eq!(kept.len(), 1);
        assert!(std::fs::read_to_string(kept[0].path()).unwrap().contains("truncated"));
        // and memory works again straight away
        m.remember(Kind::Rule, "Use the blue Chromium for WhatsApp", &["chromium", "whatsapp"]).unwrap();
        drop(m);
        let mut m = Memory::open(&dir).unwrap();
        assert!(m.recall("message Mesut on WhatsApp", DEFAULT_RECALL_CHARS).contains("blue Chromium"),
            "recall after restart reaches the planner block");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remembering_twice_merges_instead_of_duplicating() {
        let dir = folder("dedup");
        let mut m = Memory::open(&dir).unwrap();
        let a = m.remember(Kind::Preference, "Answers in Arabic", &["language"]).unwrap();
        let b = m.remember(Kind::Preference, "answers in arabic", &["arabic"]).unwrap();
        assert_eq!(a, b);
        assert_eq!(m.len(), 1);
        assert_eq!(m.list()[0].tags.len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fresh_install_memory_is_on_by_default() {
        assert!(ENABLED_BY_DEFAULT);
        let dir = folder("default-on");
        // No setup, no opt-in: open a brand-new folder and it just works.
        let mut m = Memory::open(&dir).unwrap();
        assert!(m.is_empty());
        m.remember(Kind::Preference, "The blue Chromium is the browser to use", &["chromium"]).unwrap();
        assert!(m.recall("open the browser", DEFAULT_RECALL_CHARS).contains("blue Chromium"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restart_recall_reaches_the_planner_block() {
        let dir = folder("restart");
        {
            let mut m = Memory::open(&dir).unwrap();
            m.remember(Kind::App, "Use the blue Chromium, not Chrome", &["browser", "chromium"]).unwrap();
            m.remember(Kind::Person, "Mesut likes the cat story told short", &["mesut", "whatsapp"]).unwrap();
        }
        // After a restart the recalled block the planner prompt carries
        // still names both, for a WhatsApp-to-Mesut style request.
        let mut m = Memory::open(&dir).unwrap();
        let block = m.recall("open WhatsApp and tell Mesut the cat story", DEFAULT_RECALL_CHARS);
        assert!(block.contains("Mesut"), "{block}");
        let block = m.recall("open the browser", DEFAULT_RECALL_CHARS);
        assert!(block.contains("blue Chromium"), "{block}");
        // Forget survives a restart too.
        let id = m.list().iter().find(|e| e.text.contains("Mesut")).unwrap().id;
        assert!(m.forget(id).unwrap());
        let mut m = Memory::open(&dir).unwrap();
        assert!(!m.recall("tell Mesut", DEFAULT_RECALL_CHARS).contains("cat story"));
        assert_eq!(m.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_or_truncated_file_recovers_from_backup() {
        for (name, wreck) in [("corrupt", "not json at all {{{"), ("truncated", "{\"version\":2,\"memor")] {
            let dir = folder(name);
            {
                let mut m = Memory::open(&dir).unwrap();
                m.remember(Kind::Rule, "Always ask before sending", &[]).unwrap();
                m.remember(Kind::Preference, "Answers in Arabic", &[]).unwrap();
            }
            std::fs::write(dir.join(FILE_NAME), wreck).unwrap();
            let mut m = Memory::open(&dir).unwrap(); // never an error, never off
            assert!(m.len() >= 1, "{name}: backup restored, got {}", m.len());
            assert!(m.recall("sending", DEFAULT_RECALL_CHARS).contains("Always ask"), "{name}");
            // The wreck was quarantined, not silently overwritten.
            let quarantined = std::fs::read_dir(&dir).unwrap()
                .filter_map(|e| e.ok())
                .any(|e| e.file_name().to_string_lossy().contains(".corrupt-"));
            assert!(quarantined, "{name}: corrupt file quarantined");
            // And memory keeps working afterwards.
            m.remember(Kind::Rule, "Ask before deleting", &[]).unwrap();
            assert_eq!(Memory::open(&dir).unwrap().len(), m.len());
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn corrupt_with_no_backup_starts_empty_but_on() {
        let dir = folder("corrupt-nobak");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(FILE_NAME), "garbage").unwrap();
        let mut m = Memory::open(&dir).unwrap();
        assert!(m.is_empty());
        m.remember(Kind::Preference, "Tea without sugar", &[]).unwrap();
        assert_eq!(Memory::open(&dir).unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tampered_file_fails_checksum_and_recovers() {
        let dir = folder("tamper");
        {
            let mut m = Memory::open(&dir).unwrap();
            m.remember(Kind::Rule, "Always ask before sending", &[]).unwrap();
            m.remember(Kind::Rule, "Never delete without asking", &[]).unwrap();
        }
        let path = dir.join(FILE_NAME);
        let raw = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, raw.replace("Never delete", "Always delete")).unwrap();
        let m = Memory::open(&dir).unwrap();
        assert!(m.list().iter().all(|e| !e.text.contains("Always delete")),
            "tampered entry must not load: {:?}", m.list());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn old_plain_v1_file_loads_and_migrates() {
        let dir = folder("v1");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(FILE_NAME),
            r#"{"version":1,"next_id":7,"memories":[{"id":6,"kind":"person","text":"Mesut likes short answers","tags":["mesut"],"created":1,"last_used":1,"uses":2}]}"#).unwrap();
        let mut m = Memory::open(&dir).unwrap();
        assert_eq!(m.len(), 1);
        assert!(m.recall("mesut", DEFAULT_RECALL_CHARS).contains("short answers"));
        let raw = std::fs::read_to_string(m.path()).unwrap();
        assert!(raw.contains("\"checksum\"") && raw.contains("\"version\": 2"), "{raw}");
        let id = m.remember(Kind::Rule, "Ask first", &[]).unwrap();
        assert!(id >= 7, "ids continue from the old file, got {id}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn backups_rotate_and_stay_bounded() {
        let dir = folder("backups");
        let mut m = Memory::open(&dir).unwrap();
        for i in 0..6 {
            m.remember(Kind::Episode, &format!("Thing number {i} happened"), &[]).unwrap();
        }
        for n in 1..=BACKUPS_KEPT {
            assert!(dir.join(format!("{FILE_NAME}.bak{n}")).exists(), "bak{n} exists");
        }
        assert!(!dir.join(format!("{FILE_NAME}.bak{}", BACKUPS_KEPT + 1)).exists());
        // The newest backup is the state before the last save.
        let bak = std::fs::read_to_string(dir.join(format!("{FILE_NAME}.bak1"))).unwrap();
        assert!(bak.contains("Thing number 4") && !bak.contains("Thing number 5"), "{bak}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_remembers_all_survive() {
        let dir = folder("concurrent");
        Memory::open(&dir).unwrap();
        let mut handles = Vec::new();
        for t in 0..8 {
            let dir = dir.clone();
            handles.push(std::thread::spawn(move || {
                let mut m = Memory::open(&dir).unwrap();
                for i in 0..5 {
                    m.remember(Kind::Episode, &format!("Thread {t} note {i}"), &[]).unwrap();
                }
            }));
        }
        for h in handles { h.join().unwrap(); }
        let m = Memory::open(&dir).unwrap();
        assert_eq!(m.len(), 40, "no concurrent remember lost: {}", m.len());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failure_becomes_a_lesson_recalled_next_time() {
        let dir = folder("failure-loop");
        {
            let mut m = Memory::open(&dir).unwrap();
            let id = m.learn_from_failure(
                "open WhatsApp and tell Mesut the cat story",
                "I could not find the Mesut chat",
                &["Opened Chrome".to_string()]).unwrap().expect("lesson stored");
            // The same failure again merges instead of piling up.
            let again = m.learn_from_failure(
                "open WhatsApp and tell Mesut the cat story",
                "I could not find the Mesut chat",
                &["Opened Chrome".to_string()]).unwrap().unwrap();
            assert_eq!(id, again);
            assert_eq!(m.len(), 1);
            assert_eq!(m.list()[0].kind, Kind::Correction);
        }
        // After a restart, the planner block for the same job carries
        // the lesson: existing WhatsApp window first, no new window.
        let mut m = Memory::open(&dir).unwrap();
        let block = m.recall("open WhatsApp and tell Mesut the cat story", DEFAULT_RECALL_CHARS);
        assert!(block.contains("existing WhatsApp"), "{block}");
        assert!(block.contains("do not open a new browser window"), "{block}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn proven_recipes_are_recalled_for_their_jobs() {
        let dir = folder("recipes");
        let mut m = Memory::open(&dir).unwrap();
        // Taught once (by correction / explicit remember), then recalled.
        m.learn_from_correction("no, Chrome is the main browser, use Chrome", "opened Firefox").unwrap();
        m.learn_from_correction(
            "no, WhatsApp is in the blue Chromium window, switch to the existing window",
            "opened a new Chrome window").unwrap();
        m.remember(Kind::Procedure,
            "Site-open recipe: focus the existing browser, Ctrl+L address bar, type the URL, Enter, wait, verify the title",
            &["website", "site", "browser"]).unwrap();
        m.learn_from_success("open the YouTube tab and make it fullscreen",
            &["Switched to the existing YouTube tab".into(), "Pressed f for fullscreen".into()]).unwrap();

        let block = m.recall("open the browser", DEFAULT_RECALL_CHARS);
        assert!(block.contains("Chrome is the main browser"), "{block}");
        let block = m.recall("open WhatsApp and message Mesut", DEFAULT_RECALL_CHARS);
        assert!(block.contains("blue Chromium"), "{block}");
        assert!(block.contains("switch to the existing window"), "{block}");
        let block = m.recall("open the website example.com", DEFAULT_RECALL_CHARS);
        assert!(block.contains("Ctrl+L"), "{block}");
        let block = m.recall("make the YouTube tab fullscreen", DEFAULT_RECALL_CHARS);
        assert!(block.contains("Recipe that worked"), "{block}");
        assert!(block.contains("existing YouTube tab"), "{block}");
        // One-off chatter is not learned as a recipe.
        assert_eq!(m.learn_from_success("thanks, that was nice", &["Said you are welcome".into()]).unwrap(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn screen_learning_is_private_merges_and_respects_pause() {
        let dir = folder("screen_learning");
        let mut m = Memory::open(&dir).unwrap();
        // A normal page is remembered once; seeing it again merges (uses rises).
        let a = m.learn_from_screen("Google Chrome", "Docs - Google Chrome").unwrap().expect("stored");
        let b = m.learn_from_screen("Google Chrome", "Docs - Google Chrome").unwrap().expect("merged");
        assert_eq!(a, b);
        let e = m.list().iter().find(|e| e.id == a).unwrap();
        assert!(e.text.contains("On screen: Google Chrome - Docs"), "{}", e.text);
        assert!(e.tags.contains(&"screen".to_string()));
        assert_eq!(e.kind, Kind::Episode);
        assert_eq!(e.uses, 1, "second sighting is a use, not a duplicate");
        // Sensitive windows, secrets and Swooplet's own window are skipped.
        for (app, title) in [
            ("Google Chrome", "Sign in - Google Accounts"),
            ("Firefox", "Passwords - Mozilla Firefox"),
            ("Google Chrome", "InPrivate browsing"),
            ("Bank", "Account balance"),
            ("Notepad", "password is hunter2"),
            ("Swooplet", "Swooplet settings"),
            ("Google Chrome", "about:blank"),
            ("", ""),
        ] {
            assert_eq!(m.learn_from_screen(app, title).unwrap(), None, "must skip {app}/{title}");
        }
        let before = m.len();
        // Paused stops learning entirely.
        m.set_paused(true).unwrap();
        assert_eq!(m.learn_from_screen("Visual Studio Code", "notes.txt - Visual Studio Code").unwrap(), None);
        m.set_paused(false).unwrap();
        assert_eq!(m.learn_from_screen("Visual Studio Code", "notes.txt - Visual Studio Code").unwrap().is_some(), true);
        assert_eq!(m.len(), before + 1);
        // A secret never reaches the store.
        assert!(!m.list().iter().any(|e| e.text.to_lowercase().contains("hunter2")));
    }

}
