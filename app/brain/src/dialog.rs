//! Smart dialog / blocker handling: the modal that stands between the
//! person and what they asked for.
//!
//! Detection is pure (accessibility rows in, a plan out) so it can be unit
//! tested without a screen, in English, Arabic and Turkish. The runner
//! (`run.rs`) executes the plan, re-reads the screen, and continues the
//! original task; it never dead-ends with "can't find" while a blocker
//! explains the failure.
//!
//! Policy, for the adult owner on their own machine:
//! - Age gate, cookie, notification, sign-in dismiss, popup close, region
//!   confirm, update later, error retry/dismiss: handled automatically.
//! - Captcha: reported, never solved, clicked or bypassed.
//! - Payment, delete, send, password, subscribe, transfer: always confirm
//!   first, even when they appear inside an otherwise safe dialog.
//! - Permission (camera/mic/location/notifications): denied by default;
//!   asked about only when the task itself needs that permission.
//! - A real choice (region/language with nothing preselected, ambiguous
//!   options): asked, with options; the task then resumes where it stopped.

use crate::words::{Item, Row, Screen, normalize_arabic, risky};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    AgeGate,
    Cookie,
    Notification,
    Permission,
    SignIn,
    Popup,
    Captcha,
    Region,
    Update,
    Error,
    Network,
    Payment,
    /// A modal we cannot name; only acted on in recovery (target missing).
    UnknownModal,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::AgeGate => "age gate",
            Kind::Cookie => "cookie dialog",
            Kind::Notification => "notification prompt",
            Kind::Permission => "permission prompt",
            Kind::SignIn => "sign-in prompt",
            Kind::Popup => "popup",
            Kind::Captcha => "captcha",
            Kind::Region => "region selector",
            Kind::Update => "update prompt",
            Kind::Error => "error dialog",
            Kind::Network => "network error",
            Kind::Payment => "payment dialog",
            Kind::UnknownModal => "dialog",
        }
    }
    pub fn tag(self) -> &'static str {
        match self {
            Kind::AgeGate => "age-gate",
            Kind::Cookie => "cookie",
            Kind::Notification => "notification",
            Kind::Permission => "permission",
            Kind::SignIn => "sign-in",
            Kind::Popup => "popup",
            Kind::Captcha => "captcha",
            Kind::Region => "region",
            Kind::Update => "update",
            Kind::Error => "error",
            Kind::Network => "network",
            Kind::Payment => "payment",
            Kind::UnknownModal => "dialog",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Click this row (fresh from the current screen read).
    Click(Row),
    /// Press Escape: closes many modals/menus without choosing anything.
    Escape,
    /// Reload the page (network/error recovery, browser only).
    Reload,
    /// Ask the person, with options. `Some(row)` clicks that row when
    /// chosen; `None` means "stop here" (they handle it, then say continue).
    Ask { question: String, options: Vec<(String, Option<Row>)> },
    /// Stop and report; only the person can do this (captcha, credentials).
    Report(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub kind: Kind,
    pub action: Action,
    /// The label that will be clicked, for logs/memory ("" when none).
    pub label: String,
    /// Site/app key for per-site consent memory, e.g. "youtube".
    pub site: String,
    /// Payment/delete/send/password/subscribe: confirm even though the
    /// dialog itself is one we normally clear automatically.
    pub needs_confirm: bool,
    /// One line for the panel/log: what was found and what will happen.
    pub why: String,
}

/// Fold text for matching only (never shown): case, Arabic letter forms and
/// digits, Turkish diacritics, punctuation. "İzin Ver" and "izin ver" and
/// "إغلاق"/"اغلاق" must meet in the middle.
pub fn norm(s: &str) -> String {
    let s = s.replace('İ', "i").replace('I', "ı");
    let s = normalize_arabic(&s.to_lowercase());
    let s: String = s
        .chars()
        .filter(|c| !matches!(c, '\u{300}'..='\u{36f}'))
        .map(|c| match c {
            'ş' => 's',
            'ğ' => 'g',
            'ü' => 'u',
            'ö' => 'o',
            'ç' => 'c',
            'ı' => 'i',
            'â' => 'a',
            'î' => 'i',
            'û' => 'u',
            c if c.is_alphanumeric() => c,
            _ => ' ',
        })
        .collect();
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn has(ctx: &str, phrases: &[&str]) -> bool {
    let padded = format!(" {ctx} ");
    phrases.iter().any(|p| padded.contains(&format!(" {} ", norm(p))) || ctx.contains(&norm(p)))
}


/// What a button/link *means*, regardless of site: the affirmative way
/// toward the goal, the negative way out, an informational/legal link
/// (Terms, Privacy, About — never the way "in"), or danger.
/// This is what stops "Enter" tasks landing on the Terms link: legal
/// links are informational by meaning, in every language, on any site.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Affirmative,
    Negative,
    Informational,
    Danger,
    Neutral,
}

pub fn classify(label: &str) -> Class {
    let l = norm(label);
    if dangerous(label) {
        return Class::Danger;
    }
    const INFO: &[&str] = &[
        "terms", "terms of service", "terms of use", "terms and conditions", "privacy",
        "privacy policy", "cookie policy", "about", "about us", "help", "learn more",
        "read more", "more info", "legal", "imprint", "contact", "faq",
        "الشروط", "الشروط والاحكام", "سياسه الخصوصيه", "الخصوصيه", "حول", "مساعده", "اعرف المزيد",
        "sartlar", "kullanim sartlari", "kullanim kosullari", "gizlilik", "gizlilik politikasi",
        "hakkinda", "yardim", "daha fazla bilgi", "cerez politikasi",
    ];
    if INFO.iter().any(|i| { let i = norm(i); l == i || l.starts_with(&format!("{i} ")) || l.ends_with(&format!(" {i}")) }) {
        return Class::Informational;
    }
    const NEG: &[&str] = &[
        "no", "exit", "leave", "cancel", "decline", "reject", "not now", "no thanks",
        "under 18", "go back", "close", "dismiss", "block", "dont allow",
        "لا", "خروج", "الغاء", "رفض", "ليس الان", "لا شكرا", "اغلاق", "حظر",
        "hayir", "cikis", "iptal", "reddet", "simdi degil", "kapat", "engelle",
    ];
    if NEG.iter().any(|n| { let n = norm(n); l == n || l.starts_with(&format!("{n} ")) }) {
        return Class::Negative;
    }
    const AFF: &[&str] = &[
        "yes", "enter", "accept", "agree", "continue", "confirm", "ok", "okay", "proceed",
        "allow", "got it", "i understand", "let me in", "verify", "done", "save", "apply",
        "نعم", "دخول", "ادخل", "قبول", "موافق", "اوافق", "متابعه", "استمرار", "تاكيد", "حسنا", "تم",
        "evet", "giris", "kabul", "kabul et", "devam", "devam et", "onayla", "tamam", "anladim",
    ];
    if AFF.iter().any(|a| { let a = norm(a); l == a || l.starts_with(&format!("{a} ")) || l.contains(&format!(" {a} ")) }) {
        return Class::Affirmative;
    }
    Class::Neutral
}

/// Is this a legal/informational page (Terms, Privacy) rather than the
/// goal? Used to verify after a click: landing here means the wrong
/// thing was clicked, so go back and choose the affirmative button.
pub fn is_legal_page(screen: &Screen) -> bool {
    let title = norm(&screen.title);
    has(&title, &["terms of service", "terms of use", "terms and conditions", "privacy policy",
        "الشروط والاحكام", "سياسه الخصوصيه", "kullanim sartlari", "gizlilik politikasi"])
        || screen.items.iter().take(6).any(|i| {
            matches!(i.role, "text") && has(&norm(&i.name), &["terms of service", "terms and conditions", "privacy policy", "الشروط والاحكام", "سياسه الخصوصيه", "kullanim sartlari", "gizlilik politikasi"])
                && !screen.items.iter().any(|b| b.role == "button" && classify(&b.name) == Class::Affirmative)
        })
}

/// A clickable thing on the screen, with its normalized label.
struct Cand {
    row: Row,
    label: String,
}

fn candidates(screen: &Screen) -> Vec<Cand> {
    let mut items: Vec<&Item> = screen.items.iter().collect();
    // prominence: a real button beats a link with the same words, and a
    // legal/informational link is never a dialog answer at all
    let rank = |r: &str| match r { "button" => 0, "checkbox" => 1, "item" => 2, "tab" => 3, "menu item" => 4, "link" => 5, _ => 6 };
    items.sort_by_key(|i| rank(i.role));
    items
        .into_iter()
        .filter(|i| matches!(i.role, "button" | "link" | "item" | "checkbox" | "tab" | "menu item" | "icon"))
        .filter(|i| !i.name.trim().is_empty() && classify(&i.name) != Class::Informational)
        .map(|i: &Item| Cand {
            row: Row { id: i.id, role: i.role, name: i.name.clone(), value: i.value.clone(), same: 0 },
            label: norm(&i.name),
        })
        .collect()
}

/// First candidate whose label is exactly one of `labels` (already plain),
/// skipping labels already tried this round and never-click labels.
fn pick<'a>(cands: &'a [Cand], labels: &[&str], tried: &[String]) -> Option<&'a Cand> {
    let want: Vec<String> = labels.iter().map(|l| norm(l)).collect();
    cands.iter().find(|c| want.contains(&c.label) && !tried.contains(&c.label) && !never_click(&c.label))
}

/// First candidate whose label contains one of `parts`.
fn pick_contains<'a>(cands: &'a [Cand], parts: &[&str], tried: &[String]) -> Option<&'a Cand> {
    cands.iter().find(|c| {
        parts.iter().any(|p| c.label.contains(&norm(p))) && !tried.contains(&c.label) && !never_click(&c.label)
    })
}

/// Labels that must never be auto-clicked as a way "through" a dialog:
/// leaving, being under age, installing/restarting, signing in, subscribing.
fn never_click(label: &str) -> bool {
    const NEVER: &[&str] = &[
        "exit", "leave", "under 18", "i am under", "not 18", "no i am not", "go back",
        "install now", "restart now", "restart", "update now", "sign in", "log in", "login",
        "create account", "sign up", "subscribe", "pay now", "buy now",
        "خروج", "اقل من 18", "تسجيل الدخول", "انشاء حساب", "اشترك",
        "cikis", "18 yasindan kucugum", "giris yap", "hesap olustur", "abone ol",
        "simdi yeniden baslat", "simdi yukle",
    ];
    NEVER.iter().any(|n| label == norm(n) || label.starts_with(&format!("{} ", norm(n))))
}

/// Payment / delete / send / password / transfer / subscribe wording:
/// universal confirm, whatever dialog it hides in.
pub fn dangerous(label: &str) -> bool {
    let l = norm(label);
    const DANGER: &[&str] = &[
        "pay", "payment", "checkout", "place order", "confirm order", "buy", "purchase",
        "delete", "erase", "remove account", "send", "transfer", "subscribe", "password",
        "ادفع", "الدفع", "احذف", "حذف", "ارسل", "ارسال", "تحويل", "اشترك", "كلمه السر",
        "ode", "odeme", "sil", "gonder", "transfer et", "sifre",
    ];
    risky(label) || DANGER.iter().any(|d| {
        let d = norm(d);
        l == d || l.starts_with(&format!("{d} ")) || l.ends_with(&format!(" {d}")) || l.contains(&format!(" {d} "))
    })
}

/// Per-site key from the window title: a domain when there is one
/// ("example.com - Chrome"), else the page name ("YouTube - Google Chrome"
/// -> "youtube"), else the app.
pub fn site_key(screen: &Screen) -> String {
    for tok in screen.title.split(|c: char| c.is_whitespace() || c == '|' || c == '·') {
        let t = tok.trim_matches(|c: char| !c.is_alphanumeric() && c != '.' && c != '-').to_lowercase();
        if t.contains('.') && t.rsplit('.').next().is_some_and(|tld| (2..=6).contains(&tld.len()) && tld.chars().all(|c| c.is_ascii_alphabetic())) {
            return t.trim_start_matches("www.").to_string();
        }
    }
    let head = screen.title.split(" - ").next().unwrap_or("").trim();
    let head = head.trim_start_matches(|c: char| c.is_ascii_digit() || "() ".contains(c)).trim();
    if !head.is_empty() && head.len() <= 40 {
        return norm(head).replace(' ', "-");
    }
    norm(&screen.app).replace(' ', "-")
}

/// Did the person themselves ask about the dialog? Then it is the task,
/// not a blocker in front of the task, and auto-clearing would steal it.
pub fn wants_dialog(said: &str) -> bool {
    has(
        &norm(said),
        &[
            "cookie", "cookies", "age gate", "age verification", "captcha", "popup", "pop up",
            "modal", "dialog", "notification prompt", "sign in prompt", "close the popup",
            "accept cookies", "dismiss", "كوكيز", "نافذه منبثقه", "اثبات العمر", "كابتشا",
            "cerez", "acilir pencere", "yas dogrulama", "bildirim izni",
            "what is on the screen", "what do you see", "describe the screen", "ekranda ne var",
        ],
    )
}

/// Does the task itself need the permission being asked for?
fn task_needs(said: &str, ctx: &str) -> bool {
    let s = norm(said);
    let pairs: &[(&[&str], &[&str])] = &[
        (&["camera", "كاميرا", "kamera"], &["camera", "record", "video call", "كاميرا", "سجل", "kamera", "kaydet"]),
        (&["microphone", "mic", "ميكروفون", "mikrofon"], &["microphone", "mic", "record", "voice", "ميكروفون", "سجل", "صوت", "mikrofon", "kaydet", "ses"]),
        (&["location", "الموقع", "konum"], &["location", "near me", "directions", "الموقع", "قريب", "konum", "yol tarifi"]),
        (&["notification", "اشعارات", "bildirim"], &["notification", "notify me", "اشعارات", "bildirim"]),
    ];
    pairs.iter().any(|(what, words)| has(ctx, what) && has(&s, words))
}


/// The person's language, from what they said: for questions/options.
pub fn lang(said: &str) -> &'static str {
    if said.chars().any(|c| ('\u{600}'..='\u{6ff}').contains(&c)) {
        "ar"
    } else if has(&norm(said), &["ac", "kapat", "devam", "oynat", "izle", "gir", "lutfen", "videoyu"]) {
        "tr"
    } else {
        "en"
    }
}
pub fn stop_label(said: &str) -> &'static str {
    match lang(said) { "ar" => "توقف هنا", "tr" => "Burada dur", _ => "Stop here" }
}
fn ask_text(said: &str, en: &str, ar: &str, tr: &str) -> String {
    match lang(said) { "ar" => ar, "tr" => tr, _ => en }.to_string()
}

const CLOSE: &[&str] = &["close", "dismiss", "x", "×", "✕", "✖", "اغلاق", "إغلاق", "kapat"];
const NOT_NOW: &[&str] = &[
    "not now", "maybe later", "later", "no thanks", "no thank you", "skip", "remind me later",
    "ليس الان", "لاحقا", "لا شكرا", "تخطي", "ذكرني لاحقا",
    "simdi degil", "daha sonra", "hayir tesekkurler", "atla", "sonra hatirlat",
];
const CONTINUE: &[&str] = &[
    "continue", "confirm", "ok", "okay", "done",
    "متابعه", "استمرار", "تاكيد", "تم",
    "devam et", "devam", "onayla", "tamam",
];
/// Affirmative toward the goal, but not generic toolbar verbs (Save,
/// Done, Apply) that belong to the page behind the modal.
const TOWARD_GOAL: &[&str] = &[
    "yes", "enter", "accept", "agree", "continue", "confirm", "got it", "proceed", "i understand",
    "نعم", "دخول", "ادخل", "قبول", "موافق", "اوافق", "متابعه", "استمرار", "تاكيد",
    "evet", "giris", "kabul et", "kabul ediyorum", "devam et", "devam", "onayla", "anladim",
];
fn toward_goal<'a>(cands: &'a [Cand], tried: &[String]) -> Option<&'a Cand> {
    pick(cands, TOWARD_GOAL, tried)
        .or_else(|| cands.iter().find(|c| {
            TOWARD_GOAL.iter().any(|a| c.label.starts_with(&format!("{} ", norm(a))))
                && classify(&c.row.name) == Class::Affirmative && !tried.contains(&c.label)
        }))
}

fn plan(kind: Kind, screen: &Screen, action: Action, label: &str, why: String) -> Plan {
    Plan {
        kind,
        needs_confirm: matches!(action, Action::Click(_)) && dangerous(label),
        action,
        label: label.to_string(),
        site: site_key(screen),
        why,
    }
}

fn click(kind: Kind, screen: &Screen, c: &Cand, why: &str) -> Plan {
    plan(kind, screen, Action::Click(c.row.clone()), &c.row.name, format!("{}: {}", kind.name(), why))
}

/// Detect the blocker on this screen, if any, and how to get past it.
///
/// `said`: the original task (permission need, dialog-as-task guard).
/// `blocked`: true in recovery (target not found) — only then may a
/// nameless modal be closed generically; proactively we only touch
/// dialogs we can name, so a dialog the person opened on purpose in
/// their app is left alone.
/// `tried`: normalized labels already clicked this task; a dialog that
/// survives its first answer gets the next-best answer (cookie reject
/// that loops -> accept), then Escape, then a question — never a repeat.
/// `preferred`: remembered choices (region/language names from memory).
pub fn detect(screen: &Screen, said: &str, blocked: bool, tried: &[String], preferred: &[String]) -> Option<Plan> {
    if wants_dialog(said) {
        return None;
    }
    let cands = candidates(screen);
    let mut ctx = norm(&screen.title);
    for i in &screen.items {
        ctx.push(' ');
        ctx.push_str(&norm(&i.name));
        if !i.value.is_empty() {
            ctx.push(' ');
            ctx.push_str(&norm(&i.value));
        }
    }
    let has_password_field = screen.items.iter().any(|i| {
        i.role == "field" && has(&norm(&i.name), &["password", "كلمه السر", "كلمه المرور", "sifre", "parola"])
    });

    // ---- captcha: report, never solve/click/bypass ----
    if has(&ctx, &["captcha", "recaptcha", "hcaptcha", "i am not a robot", "im not a robot", "verify you are human", "are you a robot", "ben robot degilim", "robot olmadiginizi", "لست روبوت", "تحقق انك انسان", "كابتشا"]) {
        return Some(plan(Kind::Captcha, screen, Action::Report(
            "There is a captcha on the screen. I won't solve or bypass it — please do it yourself, then say \"continue\" and I'll carry on with the same task.".into(),
        ), "", "captcha: reporting, not solving".into()));
    }

    // ---- payment / danger: confirm, never auto ----
    let pay_ctx = has(&ctx, &["payment", "checkout", "card number", "pay now", "place your order", "الدفع", "بطاقه", "odeme", "kart numarasi"]);
    if pay_ctx {
        if let Some(c) = pick(&cands, &["cancel", "close", "back", "الغاء", "iptal"], tried).filter(|_| blocked) {
            return Some(click(Kind::Payment, screen, c, "closing it instead of paying"));
        }
        if let Some(c) = cands.iter().find(|c| {
            has(&c.label, &["pay", "checkout", "place order", "confirm order", "buy now", "ادفع", "ode", "odeme yap", "siparisi onayla"])
                && !tried.contains(&c.label)
        }) {
            return Some(plan(Kind::Payment, screen, Action::Ask {
                question: format!("This is a payment step (\"{}\"). Pay?", c.row.name),
                options: vec![(c.row.name.clone(), Some(c.row.clone())), (stop_label(said).into(), None)],
            }, &c.row.name, "payment: asking first".into()));
        }
    }

    // ---- age gate: the adult owner confirms and enters ----
    // Require an explicit age/verification phrase: a bare number like
    // "Memory usage - 18.1 MB" or "18 items" is not an age gate.
    let age_ctx = has(&ctx, &[
        "age verification", "verify your age", "age gate", "are you over 18", "over 18",
        "are you 18", "18 or older", "under 18", "years old", "adults only",
        "adult content", "enter your age", "date of birth", "birth date", "birthday",
        "العمر", "فوق 18", "اقل من 18", "للبالغين", "عمرك", "سنك", "تاريخ الميلاد",
        "yas dogrulama", "yasindan buyuk", "yasiniz", "18 yas", "yetiskin", "dogum tarihi",
    ]) && has(&ctx, &["18", "age", "adult", "العمر", "عمر", "سن", "بالغ", "yas", "yetiskin"]);
    if age_ctx {
        // an unchecked "I am 18 / I agree" checkbox comes before Enter
        if let Some(c) = cands.iter().find(|c| {
            c.row.role == "checkbox" && c.row.value != "on" && !tried.contains(&c.label)
                && (c.label.contains("18") || has(&c.label, &["agree", "اوافق", "kabul ediyorum", "onayliyorum"]))
        }) {
            return Some(click(Kind::AgeGate, screen, c, "ticking the age confirmation"));
        }
        // "18+" must be matched on the raw label: norm() drops '+', which made
        // "18+" match any text containing the number 18 (e.g. memory usage).
        if let Some(c) = cands.iter().find(|c| !tried.contains(&c.label) && c.row.name.to_lowercase().split_whitespace().any(|w| w.trim_matches(|ch: char| !ch.is_alphanumeric() && ch != '+') == "18+")) {
            return Some(click(Kind::AgeGate, screen, c, "confirming 18+"));
        }
        if let Some(c) = pick_contains(&cands, &["i am 18", "im 18", "i am over 18", "over 18", "18 or older", "yes i am", "عمري 18", "فوق 18", "اكبر من 18", "18 yasindayim", "18 yasindan buyugum", "18 yasindan buyuk"], tried) {
            return Some(click(Kind::AgeGate, screen, c, "confirming 18+"));
        }
        if let Some(c) = pick(&cands, &["enter", "enter site", "i agree", "agree", "yes", "دخول", "ادخل", "اوافق", "نعم", "giris", "siteye gir", "kabul ediyorum", "evet"], tried) {
            return Some(click(Kind::AgeGate, screen, c, "entering"));
        }
        // unseen wording: the affirmative button, by meaning and prominence
        // (candidates are button-first; legal links were already excluded)
        if let Some(c) = toward_goal(&cands, tried) {
            return Some(click(Kind::AgeGate, screen, c, "entering (affirmative button)"));
        }
    }

    // ---- cookie consent: reject/essential first, accept if that is all ----
    if has(&ctx, &["cookie", "cookies", "كوكيز", "ملفات تعريف الارتباط", "cerez"]) {
        if let Some(c) = pick(&cands, &["reject all", "reject", "only necessary", "necessary only", "essential only", "only essential", "decline", "رفض الكل", "رفض", "الضروريه فقط", "tumunu reddet", "reddet", "yalnizca gerekli", "sadece gerekli"], tried) {
            return Some(click(Kind::Cookie, screen, c, "rejecting cookies"));
        }
        if let Some(c) = pick(&cands, &["accept all", "allow all", "accept cookies", "accept", "allow cookies", "agree", "i agree", "ok", "got it", "قبول الكل", "قبول", "موافق", "اوافق", "tumunu kabul et", "kabul et", "kabul ediyorum", "izin ver"], tried) {
            return Some(click(Kind::Cookie, screen, c, "accepting cookies"));
        }
        if has(&ctx, &["we use", "uses cookies", "consent", "privacy choices", "نستخدم", "موافقه", "kullaniyoruz", "onay"]) {
            if let Some(c) = pick(&cands, CLOSE, tried) {
                return Some(click(Kind::Cookie, screen, c, "closing the cookie dialog"));
            }
        }
    }

    // ---- notification / permission prompts: deny unless the task needs it ----
    let notif_ctx = has(&ctx, &["notifications", "notify you", "send you notifications", "الاشعارات", "اشعارات", "bildirim"]);
    let perm_ctx = has(&ctx, &["wants to use", "wants to access", "allow access", "use your camera", "use your microphone", "know your location", "السماح بالوصول", "kullanmak istiyor", "erisim izni"]);
    if notif_ctx || perm_ctx {
        let kind = if perm_ctx && !notif_ctx { Kind::Permission } else { Kind::Notification };
        let allow = pick(&cands, &["allow", "allow notifications", "yes", "السماح", "اسمح", "izin ver", "evet"], tried);
        let deny = pick(&cands, &["block", "dont allow", "do not allow", "no thanks", "not now", "حظر", "عدم السماح", "لا تسمح", "engelle", "izin verme", "simdi degil"], tried)
            .or_else(|| pick(&cands, CLOSE, tried));
        if task_needs(said, &ctx) {
            if let (Some(a), Some(d)) = (allow, deny) {
                return Some(plan(kind, screen, Action::Ask {
                    question: format!("The {} asks for permission and your task may need it. Allow?", kind.name()),
                    options: vec![(a.row.name.clone(), Some(a.row.clone())), (d.row.name.clone(), Some(d.row.clone())), (stop_label(said).into(), None)],
                }, "", format!("{}: task may need it, asking", kind.name())));
            }
        }
        if let Some(c) = deny {
            return Some(click(kind, screen, c, "denying by default"));
        }
        if allow.is_some() {
            // only Allow on offer: Escape rather than grant by default
            return Some(plan(kind, screen, Action::Escape, "", format!("{}: only Allow offered, escaping instead", kind.name())));
        }
    }

    // ---- sign-in wall / prompt: dismiss it; credentials are the person's ----
    let signin_ctx = has(&ctx, &["sign in", "log in", "login", "create account", "تسجيل الدخول", "انشاء حساب", "giris yap", "oturum ac", "hesap olustur"]);
    if signin_ctx {
        if let Some(c) = pick(&cands, &["not now", "maybe later", "no thanks", "continue as guest", "guest", "skip", "ليس الان", "لاحقا", "لا شكرا", "المتابعه كضيف", "تخطي", "simdi degil", "daha sonra", "misafir olarak devam et", "atla"], tried)
            .or_else(|| pick(&cands, CLOSE, tried))
        {
            return Some(click(Kind::SignIn, screen, c, "dismissing the sign-in prompt"));
        }
        if has_password_field {
            return Some(plan(Kind::SignIn, screen, Action::Report(
                "This page needs a sign-in with a password. I never type passwords — please sign in yourself, then say \"continue\" and I'll carry on with the same task.".into(),
            ), "", "sign-in: credentials needed, reporting".into()));
        }
    }

    // ---- region / language selector ----
    if has(&ctx, &["select your country", "choose your country", "select region", "choose region", "select language", "choose language", "country or region", "اختر البلد", "اختر الدوله", "اختر اللغه", "ulkenizi secin", "bolge secin", "dil secin", "ulke sec"]) {
        // a remembered choice wins
        for pref in preferred {
            let p = norm(pref);
            if let Some(c) = cands.iter().find(|c| c.label == p && !tried.contains(&c.label)) {
                return Some(click(Kind::Region, screen, c, "choosing the remembered region"));
            }
        }
        // something preselected + Continue/Confirm: just confirm it
        if let Some(c) = pick(&cands, CONTINUE, tried) {
            return Some(click(Kind::Region, screen, c, "confirming the preselected region"));
        }
        // a real choice: ask, with the options on screen
        let options: Vec<(String, Option<Row>)> = cands
            .iter()
            .filter(|c| !never_click(&c.label) && classify(&c.row.name) == Class::Neutral && c.label.chars().count() > 1)
            .take(4)
            .map(|c| (c.row.name.clone(), Some(c.row.clone())))
            .collect();
        if options.len() >= 2 {
            return Some(plan(Kind::Region, screen, Action::Ask {
                question: ask_text(said, "Which region/language should I choose?", "أي بلد/لغة أختار؟", "Hangi ülke/dili seçeyim?"),
                options,
            }, "", "region: asking with options".into()));
        }
        if let Some(c) = pick(&cands, CLOSE, tried) {
            return Some(click(Kind::Region, screen, c, "closing the region selector"));
        }
    }

    // ---- update prompt: later, never restart/install unasked ----
    if has(&ctx, &["update available", "a new version", "restart to update", "update is ready", "تحديث متاح", "guncelleme mevcut", "yeni surum"]) {
        if let Some(c) = pick(&cands, NOT_NOW, tried).or_else(|| pick(&cands, CLOSE, tried)) {
            return Some(click(Kind::Update, screen, c, "postponing the update"));
        }
        if let Some(c) = cands.iter().find(|c| has(&c.label, &["restart", "install", "update now", "اعد التشغيل", "yeniden baslat", "yukle"]) && !tried.contains(&c.label)) {
            return Some(plan(Kind::Update, screen, Action::Ask {
                question: format!("An update wants \"{}\", which interrupts what you're doing. Do it now?", c.row.name),
                options: vec![(c.row.name.clone(), Some(c.row.clone())), (stop_label(said).into(), None)],
            }, &c.row.name, "update: asking before restarting".into()));
        }
    }

    // ---- network / error dialog: retry once (tried), else dismiss ----
    let net_ctx = has(&ctx, &["no internet", "offline", "connection failed", "network error", "cannot connect", "cant connect", "لا يوجد اتصال", "غير متصل", "baglanti hatasi", "internet yok", "cevrimdisi"]);
    let err_ctx = net_ctx || has(&ctx, &["something went wrong", "an error occurred", "error", "failed to load", "حدث خطا", "خطا", "bir hata olustu", "hata"]);
    if err_ctx {
        let kind = if net_ctx { Kind::Network } else { Kind::Error };
        if let Some(c) = pick(&cands, &["retry", "try again", "reload", "اعاده المحاوله", "حاول مره اخري", "yeniden dene", "tekrar dene", "yenile"], tried) {
            return Some(click(kind, screen, c, "retrying"));
        }
        if let Some(c) = pick(&cands, &["ok", "okay", "dismiss", "close", "got it", "حسنا", "اغلاق", "tamam", "kapat"], tried) {
            return Some(click(kind, screen, c, "dismissing the error"));
        }
        if net_ctx && blocked && !tried.contains(&"reload".to_string()) {
            return Some(plan(Kind::Network, screen, Action::Reload, "reload", "network: reloading the page".into()));
        }
    }

    // ---- promo / newsletter popup ----
    if has(&ctx, &["newsletter", "subscribe to", "discount", "special offer", "% off", "join now", "النشه البريديه", "خصم", "عرض خاص", "bulten", "indirim", "ozel teklif"]) {
        if let Some(c) = pick(&cands, NOT_NOW, tried).or_else(|| pick(&cands, CLOSE, tried)) {
            return Some(click(Kind::Popup, screen, c, "closing the popup"));
        }
    }

    // ---- nameless modal: recovery only ----
    if blocked {
        let modalish = screen.items.iter().any(|i| i.role == "text")
            || has(&ctx, &["dialog", "popup", "نافذه", "pencere"]);
        if modalish {
            if let Some(c) = toward_goal(&cands, tried).filter(|c| !dangerous(&c.row.name)) {
                return Some(click(Kind::UnknownModal, screen, c, "the affirmative way through"));
            }
        }
        if let Some(c) = pick(&cands, NOT_NOW, tried)
            .or_else(|| pick(&cands, &["got it", "ok", "okay", "حسنا", "tamam"], tried))
            .or_else(|| pick(&cands, CLOSE, tried))
        {
            if modalish {
                return Some(click(Kind::UnknownModal, screen, c, "closing the dialog in the way"));
            }
        }
    }
    None
}

/// Why the target is probably missing, in one line, for the final message
/// and the memory log. Never a bare "can't find".
pub fn diagnose(screen: &Screen) -> String {
    let mut ctx = norm(&screen.title);
    for i in &screen.items {
        ctx.push(' ');
        ctx.push_str(&norm(&i.name));
    }
    if screen.items.is_empty() {
        return format!("{} shows nothing readable (still loading, or the window lost focus)", if screen.app.is_empty() { "the window" } else { &screen.app });
    }
    for (phrases, what) in [
        (&["captcha", "not a robot", "كابتشا"][..], "a captcha is in the way"),
        (&["no internet", "offline", "connection failed", "غير متصل", "baglanti hatasi"][..], "the page looks offline / failed to load"),
        (&["404", "page not found", "الصفحه غير موجوده", "sayfa bulunamadi"][..], "the page says not found (404)"),
        (&["sign in", "log in", "تسجيل الدخول", "giris yap"][..], "a sign-in wall is in the way"),
        (&["cookie", "كوكيز", "cerez"][..], "a cookie dialog is in the way"),
        (&["something went wrong", "error", "حدث خطا", "hata"][..], "an error message is on the page"),
    ] {
        if has(&ctx, phrases) {
            return what.into();
        }
    }
    format!("it is not among the {} things readable in {}{}", screen.items.len(), screen.app, if screen.title.is_empty() { String::new() } else { format!(" (\"{}\")", screen.title) })
}

/// The consent-memory line for a handled blocker: blocker -> action ->
/// outcome, keyed per site so the same consent is remembered, not re-asked.
pub fn memory_line(p: &Plan, outcome: &str) -> String {
    let site = if p.site.is_empty() { "this site".to_string() } else { p.site.clone() };
    match &p.action {
        Action::Click(_) => format!("On {site}, {}: clicked \"{}\" automatically -> {outcome}", p.kind.name(), p.label),
        Action::Escape => format!("On {site}, {}: pressed Escape -> {outcome}", p.kind.name()),
        Action::Reload => format!("On {site}, {}: reloaded the page -> {outcome}", p.kind.name()),
        Action::Ask { .. } => format!("On {site}, {}: asked the person -> {outcome}", p.kind.name()),
        Action::Report(_) => format!("On {site}, {}: reported to the person, not handled automatically -> {outcome}", p.kind.name()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(title: &str, items: &[(&'static str, &str)]) -> Screen {
        Screen {
            app: "Google Chrome".into(),
            title: title.into(),
            items: items.iter().enumerate().map(|(i, (role, name))| Item { id: i as u64 + 1, role, name: name.to_string(), value: String::new() }).collect(),
            size: (1440.0, 900.0),
            scale: 1.0,
            ..Default::default()
        }
    }
    fn label(p: &Plan) -> &str {
        &p.label
    }
    fn go(s: &Screen) -> Plan {
        detect(s, "open the video and play it", false, &[], &[]).expect("a plan")
    }

    #[test]
    fn age_gate_en_ar_tr() {
        for (title, items, want) in [
            ("Example - Google Chrome", vec![("text", "Are you over 18? This site is for adults."), ("button", "I am 18 or older"), ("button", "Exit")], "I am 18 or older"),
            ("Example", vec![("text", "هل عمرك فوق 18؟"), ("button", "عمري فوق 18"), ("button", "خروج")], "عمري فوق 18"),
            ("Example", vec![("text", "Yaş doğrulama: 18 yaşından büyük müsünüz?"), ("button", "18 yaşındayım"), ("button", "Çıkış")], "18 yaşındayım"),
            ("Example", vec![("text", "Age verification"), ("button", "Enter"), ("button", "I am under 18")], "Enter"),
            ("Example", vec![("text", "Verify your age"), ("button", "دخول"), ("button", "أقل من 18")], "دخول"),
        ] {
            let p = go(&screen(title, &items));
            assert_eq!((p.kind, label(&p)), (Kind::AgeGate, want), "{items:?}");
            assert!(!p.needs_confirm);
        }
        // unchecked age checkbox first, then Enter on the next round
        let s = screen("Example", &[("text", "Are you 18?"), ("checkbox", "I agree I am 18"), ("button", "Enter")]);
        assert_eq!(label(&go(&s)), "I agree I am 18");
    }

    #[test]
    fn unrelated_number_18_is_not_an_age_gate() {
        for (title, items) in [
            ("127.0.0.1 Block Test - Solved - Google Chrome", vec![("text", "Solved. You can continue now."), ("item", "127.0.0.1 Block Test - Solved - Memory usage - 18.1 MB")]),
            ("Files", vec![("text", "18 items selected"), ("button", "Open")]),
            ("Shop", vec![("text", "Sale: 18% off"), ("button", "Buy")]),
        ] {
            let s = screen(title, &items);
            assert!(detect(&s, "continue", false, &[], &[]).is_none(), "{title} misclassified as a blocker: {:?}", detect(&s, "continue", false, &[], &[]).map(|p| (p.kind, p.label)));
        }
        // Real age wording still matches.
        for items in [
            vec![("text", "You must be 18 years old to view this content."), ("button", "Enter")],
            vec![("text", "Age verification"), ("button", "Enter")],
            vec![("text", "هل عمرك فوق 18؟"), ("button", "دخول")],
            vec![("text", "Yaş doğrulama: 18 yaşından büyük müsünüz?"), ("button", "18 yaşındayım")],
        ] {
            let s = screen("Example", &items);
            assert!(matches!(detect(&s, "play", false, &[], &[]).map(|p| p.kind), Some(Kind::AgeGate)), "{items:?}");
        }
    }

    #[test]
    fn cookie_reject_first_then_accept() {
        for (items, want) in [
            (vec![("text", "We use cookies"), ("button", "Accept all"), ("button", "Reject all")], "Reject all"),
            (vec![("text", "We use cookies"), ("button", "Accept all"), ("button", "Manage preferences")], "Accept all"),
            (vec![("text", "نستخدم ملفات تعريف الارتباط (كوكيز)"), ("button", "قبول الكل"), ("button", "رفض الكل")], "رفض الكل"),
            (vec![("text", "Çerez kullanıyoruz"), ("button", "Tümünü kabul et"), ("button", "Tümünü reddet")], "Tümünü reddet"),
            (vec![("text", "Çerezler"), ("button", "Kabul et")], "Kabul et"),
        ] {
            let p = go(&screen("Site - Google Chrome", &items));
            assert_eq!((p.kind, label(&p)), (Kind::Cookie, want), "{items:?}");
        }
        // reject looped (dialog still there): next round accepts, never repeats
        let s = screen("Site", &[("text", "We use cookies"), ("button", "Accept all"), ("button", "Reject all")]);
        let p = detect(&s, "play it", false, &["reject all".into()], &[]).unwrap();
        assert_eq!(label(&p), "Accept all");
    }

    #[test]
    fn notification_and_permission_deny_by_default() {
        for (items, want) in [
            (vec![("text", "example.com wants to send you notifications"), ("button", "Allow"), ("button", "Block")], "Block"),
            (vec![("text", "هل تريد تلقي الإشعارات؟"), ("button", "السماح"), ("button", "حظر")], "حظر"),
            (vec![("text", "Bildirim göndermek istiyor"), ("button", "İzin ver"), ("button", "Engelle")], "Engelle"),
            (vec![("text", "example.com wants to use your camera"), ("button", "Allow"), ("button", "Block")], "Block"),
        ] {
            let p = go(&screen("Site", &items));
            assert_eq!(label(&p), want, "{items:?}");
        }
        // only Allow offered -> Escape, never grant by default
        let s = screen("Site", &[("text", "wants to send you notifications"), ("button", "Allow")]);
        assert_eq!(go(&s).action, Action::Escape);
        // task needs the camera -> ask with options instead of denying
        let s = screen("Site", &[("text", "example.com wants to use your camera"), ("button", "Allow"), ("button", "Block")]);
        let p = detect(&s, "start a video call and record it with the camera", false, &[], &[]).unwrap();
        assert!(matches!(p.action, Action::Ask { ref options, .. } if options.len() == 3));
    }

    #[test]
    fn signin_dismissed_password_reported() {
        for (items, want) in [
            (vec![("text", "Sign in to continue"), ("button", "Sign in"), ("button", "Not now")], "Not now"),
            (vec![("text", "Log in"), ("button", "Continue as guest"), ("button", "Create account")], "Continue as guest"),
            (vec![("text", "تسجيل الدخول"), ("button", "ليس الآن"), ("button", "تسجيل الدخول")], "ليس الآن"),
            (vec![("text", "Giriş yap"), ("button", "Şimdi değil"), ("button", "Giriş yap")], "Şimdi değil"),
            (vec![("text", "Sign in"), ("button", "Close")], "Close"),
        ] {
            let p = go(&screen("Site", &items));
            assert_eq!((p.kind, label(&p)), (Kind::SignIn, want), "{items:?}");
        }
        // real credential wall: report, never type a password
        let s = screen("Site", &[("text", "Sign in"), ("field", "Email"), ("field", "Password"), ("button", "Sign in")]);
        let p = go(&s);
        assert!(matches!(p.action, Action::Report(ref r) if r.contains("password")), "{p:?}");
    }

    #[test]
    fn captcha_is_reported_never_clicked() {
        for items in [
            vec![("text", "Please complete the captcha"), ("checkbox", "I'm not a robot")],
            vec![("text", "Verify you are human"), ("button", "Verify")],
            vec![("text", "Ben robot değilim"), ("checkbox", "Ben robot değilim")],
            vec![("text", "لست روبوت - كابتشا"), ("checkbox", "لست روبوت")],
        ] {
            let p = go(&screen("Site", &items));
            assert_eq!(p.kind, Kind::Captcha);
            assert!(matches!(p.action, Action::Report(_)), "{p:?}");
        }
    }

    #[test]
    fn popup_region_update_error() {
        let p = go(&screen("Site", &[("text", "Join our newsletter for 20% off"), ("button", "Subscribe"), ("button", "No thanks")]));
        assert_eq!((p.kind, label(&p)), (Kind::Popup, "No thanks"));
        let p = go(&screen("Site", &[("text", "اشترك في النشرة البريدية - خصم"), ("button", "لا شكرا")]));
        assert_eq!(label(&p), "لا شكرا");
        // region: preselected + Continue is automatic; a bare choice asks
        let p = go(&screen("Site", &[("text", "Select your country"), ("item", "Egypt"), ("button", "Continue")]));
        assert_eq!((p.kind, label(&p)), (Kind::Region, "Continue"));
        let s = screen("Site", &[("text", "Choose your country"), ("button", "Egypt"), ("button", "Türkiye"), ("button", "United States")]);
        let p = go(&s);
        assert!(matches!(p.action, Action::Ask { ref options, .. } if options.len() == 3), "{p:?}");
        // remembered region wins without asking
        let p = detect(&s, "play it", false, &[], &["Egypt".into()]).unwrap();
        assert_eq!(label(&p), "Egypt");
        let p = go(&screen("Site", &[("text", "Ülkenizi seçin"), ("button", "Devam et")]));
        assert_eq!(label(&p), "Devam et");
        // update: later automatic, restart-only asks
        let p = go(&screen("App", &[("text", "Update available"), ("button", "Restart now"), ("button", "Remind me later")]));
        assert_eq!((p.kind, label(&p)), (Kind::Update, "Remind me later"));
        let p = go(&screen("App", &[("text", "A new version is ready. Restart to update."), ("button", "Restart now")]));
        assert!(matches!(p.action, Action::Ask { .. }), "{p:?}");
        // error/network: retry, then dismiss; reload only in recovery
        let p = go(&screen("Site", &[("text", "Something went wrong"), ("button", "Try again"), ("button", "Dismiss")]));
        assert_eq!(label(&p), "Try again");
        let s = screen("Site", &[("text", "No internet connection"), ("button", "OK")]);
        assert_eq!(label(&go(&s)), "OK");
        let s = screen("Site", &[("text", "You are offline")]);
        assert!(detect(&s, "play it", false, &[], &[]).is_none());
        assert_eq!(detect(&s, "play it", true, &[], &[]).unwrap().action, Action::Reload);
    }

    #[test]
    fn payment_and_danger_always_confirm() {
        let s = screen("Shop - Google Chrome", &[("text", "Checkout - payment"), ("field", "Card number"), ("button", "Pay now"), ("button", "Cancel")]);
        let p = go(&s);
        assert_eq!(p.kind, Kind::Payment);
        assert!(matches!(p.action, Action::Ask { .. }), "{p:?}");
        for l in ["Pay now", "Delete account", "Send", "Place order", "ادفع الآن", "احذف", "Ödeme yap", "Sil"] {
            assert!(dangerous(l), "{l}");
        }
        for l in ["Accept all", "Enter", "Not now", "Continue", "قبول الكل", "Kabul et"] {
            assert!(!dangerous(l), "{l}");
        }
    }

    #[test]
    fn no_false_positives_on_a_plain_page() {
        // a normal page: Save/Delete/Close are content, not a blocker
        let s = screen("Notes", &[("button", "Save"), ("button", "Delete"), ("button", "Close"), ("text", "My notes about cookies and age")]);
        assert!(detect(&s, "save it", false, &[], &[]).is_none());
        // article text mentioning cookies, no consent buttons
        let s = screen("Blog", &[("text", "How cookies work"), ("link", "Read more")]);
        assert!(detect(&s, "read it", false, &[], &[]).is_none());
        // the dialog is the task itself: leave it to the person/model
        let s = screen("Site", &[("text", "We use cookies"), ("button", "Accept all")]);
        assert!(detect(&s, "accept the cookies", false, &[], &[]).is_none());
        // nameless modal: only in recovery, and only with modal-ish text
        let s = screen("Site", &[("text", "Welcome!"), ("button", "Got it")]);
        assert!(detect(&s, "play it", false, &[], &[]).is_none());
        assert_eq!(label(&detect(&s, "play it", true, &[], &[]).unwrap()), "Got it");
    }


    #[test]
    fn enter_never_lands_on_terms() {
        // the reported bug: Enter/Exit age gate with legal links beside it
        for (items, want) in [
            (vec![("text", "Adults only. By entering you agree to our Terms of Service and Privacy Policy."),
                  ("link", "Terms of Service"), ("link", "Privacy Policy"),
                  ("button", "Enter"), ("button", "Exit")], "Enter"),
            (vec![("text", "للبالغين فقط، فوق 18. بالدخول أنت توافق على الشروط والأحكام وسياسة الخصوصية."),
                  ("link", "الشروط والأحكام"), ("link", "سياسة الخصوصية"),
                  ("button", "دخول"), ("button", "خروج")], "دخول"),
            (vec![("text", "Yetişkinler için, 18+. Girerek Kullanım Şartları ve Gizlilik Politikasını kabul edersiniz."),
                  ("link", "Kullanım Şartları"), ("link", "Gizlilik Politikası"),
                  ("button", "Giriş"), ("button", "Çıkış")], "Giriş"),
            // unseen wording, no exact label known: affirmative by meaning
            (vec![("text", "You must be 18 years old to view this content."),
                  ("link", "Terms"), ("button", "I understand, continue"), ("button", "Leave")],
             "I understand, continue"),
            (vec![("text", "18 yaşından büyük olmalısınız."),
                  ("link", "Şartlar"), ("button", "Anladım, devam et"), ("button", "Çıkış")],
             "Anladım, devam et"),
        ] {
            let p = go(&screen("Site - Google Chrome", &items));
            assert_eq!((p.kind, label(&p)), (Kind::AgeGate, want), "{items:?}");
        }
        for (l, want) in [
            ("Enter", Class::Affirmative), ("Yes", Class::Affirmative), ("دخول", Class::Affirmative),
            ("Evet", Class::Affirmative), ("Exit", Class::Negative), ("خروج", Class::Negative),
            ("Çıkış", Class::Negative), ("Terms of Service", Class::Informational),
            ("Privacy Policy", Class::Informational), ("الشروط والأحكام", Class::Informational),
            ("Kullanım Şartları", Class::Informational), ("Pay now", Class::Danger),
        ] {
            assert_eq!(classify(l), want, "{l}");
        }
        // a legal page is recognized for post-click verification
        assert!(is_legal_page(&screen("Terms of Service - Google Chrome", &[("text", "Terms of Service")])));
        assert!(!is_legal_page(&screen("Video - Google Chrome", &[("text", "Adults only 18+"), ("button", "Enter")])));
    }

    #[test]
    fn site_key_and_memory_line() {
        assert_eq!(site_key(&screen("(33) YouTube - Google Chrome", &[])), "youtube");
        assert_eq!(site_key(&screen("example.com - Google Chrome", &[])), "example.com");
        assert_eq!(site_key(&screen("www.example.co.uk | Home", &[])), "example.co.uk");
        let p = go(&screen("YouTube - Google Chrome", &[("text", "We use cookies"), ("button", "Accept all")]));
        assert_eq!(memory_line(&p, "cleared, continued the task"),
            "On youtube, cookie dialog: clicked \"Accept all\" automatically -> cleared, continued the task");
        assert!(diagnose(&screen("Site", &[("text", "404 page not found")])).contains("404"));
        assert!(diagnose(&screen("Site", &[])).contains("nothing readable"));
    }
}
