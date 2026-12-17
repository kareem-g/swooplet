//! Long-term memory: small typed notes the person has taught Swooplet, kept
//! in one JSON file in a folder the host chooses, and recalled as a short
//! text block the planner can read before it acts.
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
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn tidy(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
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
    for w in s.to_lowercase().split(|c: char| !c.is_alphanumeric()) {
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

impl Memory {
    /// Open (creating if needed) the memory folder and load what is there.
    /// A corrupt file is an error rather than being silently overwritten.
    pub fn open(folder: &Path) -> Result<Memory, String> {
        std::fs::create_dir_all(folder)
            .map_err(|e| format!("cannot make the memory folder {}: {e}", folder.display()))?;
        let path = folder.join(FILE_NAME);
        let mut memory = Memory { folder: folder.to_path_buf(), entries: Vec::new(), next_id: 1 };
        let raw = match std::fs::read_to_string(&path) {
            Ok(raw) => raw,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(memory),
            Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
        };
        if raw.trim().is_empty() {
            return Ok(memory);
        }
        let v: Value = serde_json::from_str(&raw)
            .map_err(|e| format!("{} is not readable memory: {e}", path.display()))?;
        memory.next_id = v["next_id"].as_u64().unwrap_or(1).max(1);
        if let Some(list) = v["memories"].as_array() {
            for item in list {
                let (Some(id), Some(kind), Some(text)) = (
                    item["id"].as_u64(),
                    item["kind"].as_str().and_then(Kind::parse),
                    item["text"].as_str(),
                ) else {
                    continue; // skip a broken entry, keep the rest
                };
                if looks_secret(text) {
                    continue; // never resurrect a secret, however it got in
                }
                let tags = item["tags"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|t| t.as_str().map(str::to_string)).collect())
                    .unwrap_or_default();
                memory.entries.push(MemoryEntry {
                    id,
                    kind,
                    text: text.to_string(),
                    tags,
                    created: item["created"].as_u64().unwrap_or(0),
                    last_used: item["last_used"].as_u64().unwrap_or(0),
                    uses: item["uses"].as_u64().unwrap_or(0),
                });
                memory.next_id = memory.next_id.max(id + 1);
            }
        }
        Ok(memory)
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

    /// Remember one thing. Returns its id. Remembering the same kind and
    /// text again merges tags and counts as a use instead of duplicating.
    /// Text that looks like a secret is refused.
    pub fn remember(&mut self, kind: Kind, text: &str, tags: &[&str]) -> Result<u64, String> {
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
        let before = self.entries.clone();
        let at = now();
        let id = if let Some(old) = self
            .entries
            .iter_mut()
            .find(|e| e.kind == kind && e.text.eq_ignore_ascii_case(&text))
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
        if max_chars == 0 || self.entries.is_empty() {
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
            let score = overlap
                + e.kind.weight()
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
        for (_, i) in ranked {
            let e = &self.entries[i];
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
        for i in used {
            self.entries[i].uses += 1;
            self.entries[i].last_used = at;
        }
        let _ = self.save(); // use counts are nice to keep, never vital
        block
    }

    /// Learn from a correction. `said` is what the person said, `did` is
    /// what Swooplet had just done (may be empty). When `said` sounds like
    /// a correction ("no, use Firefox", "always ask first", "لا، مش كده")
    /// it is stored as a [`Kind::Correction`] and its id is returned;
    /// otherwise nothing is stored and `None` comes back. A correction
    /// carrying a secret is quietly dropped, never stored.
    pub fn learn_from_correction(&mut self, said: &str, did: &str) -> Result<Option<u64>, String> {
        let said = tidy(said);
        if said.is_empty() || !sounds_like_correction(&said) {
            return Ok(None);
        }
        let did = tidy(did);
        let text = if did.is_empty() {
            said.clone()
        } else {
            format!("{said} (before, it wrongly did: {})", cut(&did, 160))
        };
        match self.remember(Kind::Correction, &text, &[]) {
            Ok(id) => Ok(Some(id)),
            Err(e) if e.contains("secret") => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn save(&self) -> Result<(), String> {
        let v = json!({
            "version": 1,
            "next_id": self.next_id,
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
        // Write beside the real file, then rename over it, so a crash
        // mid-write can never leave half a memory file behind.
        let tmp = self.folder.join(format!(".{FILE_NAME}.tmp-{}", std::process::id()));
        let write = (|| -> std::io::Result<()> {
            use std::io::Write;
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(body.as_bytes())?;
            f.sync_all()?;
            std::fs::rename(&tmp, self.path())
        })();
        if let Err(e) = write {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("cannot save memory in {}: {e}", self.folder.display()));
        }
        Ok(())
    }
}

fn sounds_like_correction(said: &str) -> bool {
    let low = format!(" {} ", said.to_lowercase());
    const CUES: [&str; 26] = [
        " no ", " no,", " nope", " not that", " wrong", " instead",
        " always ", " never ", " don't ", " do not ", " remember ",
        " from now on", " i said ", " i meant ", " use the other",
        "لا،", " لا ", "مش كده", "غلط", "بدل ", "دايما", "دائماً",
        "أبداً", "ابدا", "افتكر", "تذكر",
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
        // A correction carrying a secret stores nothing and does not fail.
        let before = m.len();
        assert_eq!(m.learn_from_correction("no, the password is hunter2", "").unwrap(), None);
        assert_eq!(m.len(), before);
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
}
