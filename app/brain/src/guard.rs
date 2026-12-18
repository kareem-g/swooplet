//! The universal safety gate: confirmation is decided by what the executor is
//! about to do, not by the language the person spoke.
//!
//! Three layers, in the order they are trusted:
//! 1. Executor semantics + live UI structure (this module): the action itself
//!    (delete key after select-all, Enter in a filled composer, close with an
//!    edited document, typing into a secure field, dragging onto a trash
//!    icon), the target element's role/icon, its neighbours (a password field,
//!    a card number, an amount, a recipient), and the destination.
//! 2. A typed intent from the planner/router ([`Intent`]): the model that
//!    understood the command — in any language — declares `risk send to=…`
//!    before the committing action, and deterministic code here enforces it.
//!    This is also the model's self-check. It can only ever raise the gate:
//!    `risk none` never cancels executor or keyword evidence.
//! 3. Keywords ([`crate::words::risky`], English/Arabic) as a fast path only.
//!    No new language is added here; a German or Italian command is caught by
//!    layers 1–2, which never look at the command's words.
//!
//! Honest limit: a bare labelled button ("Löschen") with no icon, no dialog
//! context and a planner that failed to declare intent is indistinguishable
//! from any other button without a lexicon. That is why the planner intent is
//! part of the action protocol, not an optional hint.

use crate::words::{Row, enter_sends, risky};

/// What kind of committing action this is. The planner protocol uses these
/// names: `risk send to=Mesut`, `risk pay amount=49.99`, …
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Risk {
    Send,
    Delete,
    Pay,
    CloseUnsaved,
    Password,
    Overwrite,
    Install,
    ShareUpload,
    /// Legacy keyword hits that are none of the above (log out, restart,
    /// submit, publish is ShareUpload, …). Still asks.
    Commit,
}
impl Risk {
    pub fn name(self) -> &'static str {
        match self {
            Risk::Send => "send",
            Risk::Delete => "delete",
            Risk::Pay => "pay",
            Risk::CloseUnsaved => "close-unsaved",
            Risk::Password => "password",
            Risk::Overwrite => "overwrite",
            Risk::Install => "install",
            Risk::ShareUpload => "share",
            Risk::Commit => "commit",
        }
    }
    fn parse(s: &str) -> Option<Risk> {
        Some(match s {
            "send" => Risk::Send,
            "delete" => Risk::Delete,
            "pay" | "purchase" | "buy" => Risk::Pay,
            "close-unsaved" | "close_unsaved" | "close" => Risk::CloseUnsaved,
            "password" => Risk::Password,
            "overwrite" | "replace" => Risk::Overwrite,
            "install" => Risk::Install,
            "share" | "upload" | "publish" => Risk::ShareUpload,
            "commit" => Risk::Commit,
            _ => return None,
        })
    }
}

/// Who declared this intent. Recorded as evidence; never shown as a reason to
/// skip asking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// The model, in the same answer as the action (its self-check).
    Planner,
    /// Deterministic routing code that already knows what it is doing
    /// (e.g. the "send <person> …" path, after opening that chat).
    Router,
    /// The executor action + live UI structure.
    Executor,
    /// English/Arabic keyword fast path.
    Keyword,
}

/// The typed intent+risk schema. `to` is the recipient or destination,
/// `amount` a price as read from the screen, `target` the thing acted on.
/// A password value is never put in here.
#[derive(Clone, Debug, PartialEq)]
pub struct Intent {
    pub risk: Risk,
    pub target: Option<String>,
    pub to: Option<String>,
    pub amount: Option<String>,
    pub source: Source,
}
impl Intent {
    pub fn new(risk: Risk, source: Source) -> Intent {
        Intent { risk, target: None, to: None, amount: None, source }
    }
}

/// One planner protocol line: `risk send to=Mesut`, `risk pay amount=49,99€`,
/// `risk delete target=report.pdf`, `risk none`.
/// `risk none` parses to `None` and — by design — clears nothing.
pub fn parse_intent(rest: &str) -> Option<Intent> {
    let mut parts = rest.split_whitespace();
    let risk = Risk::parse(&parts.next()?.to_lowercase())?;
    let mut intent = Intent::new(risk, Source::Planner);
    for part in parts {
        // values may contain spaces only via the last field; keep it simple:
        // key=value, value is one token (names with spaces arrive from the
        // live UI read-back instead, which is more trustworthy anyway).
        if let Some((k, v)) = part.split_once('=') {
            let v = v.trim_matches(|c| c == '"' || c == '\'').to_string();
            if v.is_empty() {
                continue;
            }
            match k.to_lowercase().as_str() {
                "to" | "recipient" | "destination" => intent.to = Some(v),
                "amount" | "price" => intent.amount = Some(v),
                "target" | "what" => intent.target = Some(v),
                _ => {}
            }
        } else if intent.to.is_none() && matches!(risk, Risk::Send | Risk::ShareUpload) {
            intent.to = Some(part.to_string());
        } else if intent.target.is_none() {
            intent.target = Some(part.to_string());
        }
    }
    Some(intent)
}

/// What the executor is about to do, in gate terms.
#[derive(Clone, Copy, Debug)]
pub enum Action<'a> {
    /// Click/press a known row (button, menu item, icon, item, link…).
    Click(&'a Row),
    /// A menu path, "File > …".
    Menu(&'a str),
    /// A key combination after shortcut translation, e.g. "enter", "cmd+w".
    Key(&'a str),
    /// Typing; `into` is the field when the planner named one (set/type).
    Type { into: Option<&'a Row> },
    /// Setting a row's value (checkbox, field, dropdown…).
    Set(&'a Row),
    /// Dragging one row onto another (trash, share target, folder…).
    Drag { from: &'a Row, to: &'a Row },
    /// "close", "minimize", …
    Window(&'a str),
    /// Opening a program or file by name.
    Open(&'a str),
    /// A click at a picture position: the target is not in the list, so only
    /// planner intent, keywords and live read-back can judge it.
    Point,
}

/// The live screen at the moment of the committing action. The caller
/// re-reads the screen before assessing a risky-looking step, so recipient /
/// amount / destination in the confirmation come from the UI as it is now,
/// not from what the person said earlier.
pub struct Context<'a> {
    pub app: &'a str,
    pub title: &'a str,
    /// The document/window has unsaved changes (host-reported, e.g.
    /// AXDocumentEdited), independent of any wording.
    pub edited: bool,
    pub rows: &'a [Row],
    /// What the person said. Only the keyword fast path reads this.
    pub said: &'a str,
    /// Select-all was just pressed in this request.
    pub selected_all: bool,
    /// Typed intent declared by the planner/router for this action.
    pub planner: Option<Intent>,
    /// User's language for the confirmation frame ("en", "ar", "tr", …).
    /// Unknown languages fall back to the UI's own label, which the person
    /// can already read on screen.
    pub locale: &'a str,
}

/// The gate's decision: ask first, with this read-back.
#[derive(Clone, Debug, PartialEq)]
pub struct Verdict {
    pub intent: Intent,
    /// Why the gate fired, for logs/tests: "executor:enter-in-composer", …
    pub evidence: Vec<&'static str>,
    /// What to show: localized verb + live target/recipient/amount.
    pub text: String,
}

const TRASH: [&str; 4] = ["\u{1f5d1}", "\u{267b}", "\u{1f6ae}", "trash"];
const SEND_ICON: [&str; 5] = ["\u{2708}", "\u{27a4}", "\u{27a2}", "\u{2b06}", "\u{1f4e4}"];
const SHARE_ICON: [&str; 4] = ["\u{2b06}", "\u{21ea}", "\u{1f4e4}", "\u{1f517}"];
const INSTALL_EXT: [&str; 8] = [".dmg", ".pkg", ".exe", ".msi", ".deb", ".rpm", ".apk", ".appimage"];

fn has(s: &str, marks: &[&str]) -> bool {
    let low = s.to_lowercase();
    marks.iter().any(|m| low.contains(m))
}
fn is_password(row: &Row) -> bool {
    row.role == "password field" || (row.role.ends_with("field") && row.name == "Password" && row.value.is_empty())
}
fn filled(row: &Row) -> bool {
    row.role.ends_with("field") && !row.value.trim().is_empty() && row.value != "empty"
}
fn card_like(rows: &[Row]) -> bool {
    rows.iter().any(|r| {
        let v: String = r.value.chars().filter(|c| !c.is_whitespace()).collect();
        // 4242 4242 4242 4242, •••• 4242, ****4242 — shape, not language
        (v.len() >= 12 && v.chars().all(|c| c.is_ascii_digit() || c == '-' || c == '\u{2022}' || c == '*') && v.chars().filter(|c| c.is_ascii_digit()).count() >= if v.contains('\u{2022}') || v.contains('*') { 4 } else { 8 })
            || has(&r.name, &["\u{1f4b3}"])
    })
}
/// A price as written on screen: "49,99 €", "€49.99", "$12", "120 TL", "EGP 500".
pub fn amount_in(s: &str) -> Option<String> {
    const SYMBOLS: [char; 8] = ['€', '$', '£', '¥', '₹', '₽', '₺', '¢'];
    const CODES: [&str; 10] = ["EUR", "USD", "GBP", "TRY", "TL", "EGP", "SAR", "AED", "JPY", "CHF"];
    let number = |t: &str| {
        let t = t.trim_matches(|c: char| !(c.is_ascii_digit() || c == '.' || c == ','));
        (!t.is_empty() && t.chars().any(|c| c.is_ascii_digit()) && t.chars().all(|c| c.is_ascii_digit() || c == '.' || c == ',')).then(|| t.to_string())
    };
    for (i, c) in s.char_indices() {
        if SYMBOLS.contains(&c) {
            let before: String = s[..i].chars().rev().take_while(|c| c.is_ascii_digit() || *c == '.' || *c == ',' || *c == ' ').collect::<String>().chars().rev().collect();
            let after: String = s[i + c.len_utf8()..].chars().take_while(|c| c.is_ascii_digit() || *c == '.' || *c == ',' || *c == ' ').collect();
            if let Some(n) = number(&before).or_else(|| number(&after)) {
                return Some(format!("{n} {c}"));
            }
        }
    }
    let words: Vec<&str> = s.split_whitespace().collect();
    for pair in words.windows(2) {
        if CODES.contains(&pair[1].trim_matches(|c: char| !c.is_alphabetic()).to_uppercase().as_str()) {
            if let Some(n) = number(pair[0]) {
                return Some(format!("{n} {}", pair[1]));
            }
        }
        if CODES.contains(&pair[0].trim_matches(|c: char| !c.is_alphabetic()).to_uppercase().as_str()) {
            if let Some(n) = number(pair[1]) {
                return Some(format!("{} {n}", pair[0]));
            }
        }
    }
    None
}
fn filename(s: &str) -> Option<String> {
    s.split_whitespace().map(|w| w.trim_matches(|c: char| matches!(c, '"' | '\'' | '“' | '”' | '(' | ')' | ',' | ':'))).find(|w| {
        let mut it = w.rsplitn(2, '.');
        matches!((it.next(), it.next()), (Some(ext), Some(name)) if !name.is_empty() && (2..=5).contains(&ext.len()) && ext.chars().all(|c| c.is_ascii_alphanumeric()))
    }).map(str::to_string)
}
fn unsaved(ctx: &Context) -> bool {
    ctx.edited
        || ctx.title.contains('•') || ctx.title.contains('●')
        || ctx.rows.iter().any(|r| (r.role == "tab" || r.role == "text") && (r.name.contains('•') || r.name.contains('●')))
}
/// Recipient/destination read back from the live UI: an address in a field,
/// a chat/window title, a domain. Never a password value.
fn read_back(ctx: &Context, intent: &mut Intent) {
    if intent.amount.is_none() && intent.risk == Risk::Pay {
        intent.amount = ctx.rows.iter().find_map(|r| amount_in(&r.name).or_else(|| amount_in(&r.value))).or_else(|| amount_in(ctx.title));
    }
    if intent.to.is_none() && matches!(intent.risk, Risk::Send | Risk::ShareUpload) {
        intent.to = ctx.rows.iter().filter(|r| filled(r)).find_map(|r| r.value.split_whitespace().find(|w| w.contains('@') && w.contains('.')).map(str::to_string))
            .or_else(|| {
                // a chat title: "Mesut - WhatsApp" / "Mesut | Telegram"
                let t = ctx.title.split(" - ").next().unwrap_or(ctx.title).split(" | ").next().unwrap_or(ctx.title).trim();
                (!t.is_empty() && t != ctx.app && (chat_surface(ctx.app) || chat_surface(ctx.title))).then(|| t.to_string())
            });
    }
    if intent.target.is_none() && intent.risk == Risk::CloseUnsaved && !ctx.title.is_empty() {
        intent.target = Some(ctx.title.trim_end_matches(['•', '●', ' ']).to_string());
    }
}

/// The confirmation frame in the user's language. This is UI localization,
/// not safety detection: detection above never consults these tables, and an
/// unlisted language still gets the screen's own label + read-back.
fn verb(risk: Risk, locale: &str) -> &'static str {
    let lang = locale.split(['-', '_']).next().unwrap_or("en").to_lowercase();
    let table: &[&str] = match risk {
        Risk::Send => &["Send", "إرسال", "Gönder", "Enviar", "Envoyer", "Senden", "Invia"],
        Risk::Delete => &["Delete", "حذف", "Sil", "Eliminar", "Supprimer", "Löschen", "Elimina"],
        Risk::Pay => &["Pay", "دفع", "Öde", "Pagar", "Payer", "Bezahlen", "Pagare"],
        Risk::CloseUnsaved => &["Close without saving", "إغلاق بدون حفظ", "Kaydetmeden kapat", "Cerrar sin guardar", "Fermer sans enregistrer", "Ohne Speichern schließen", "Chiudi senza salvare"],
        Risk::Password => &["Use password", "استخدام كلمة المرور", "Parolayı kullan", "Usar contraseña", "Utiliser le mot de passe", "Passwort verwenden", "Usa la password"],
        Risk::Overwrite => &["Overwrite", "استبدال", "Üzerine yaz", "Sobrescribir", "Remplacer", "Überschreiben", "Sovrascrivi"],
        Risk::Install => &["Install", "تثبيت", "Yükle", "Instalar", "Installer", "Installieren", "Installa"],
        Risk::ShareUpload => &["Share", "مشاركة", "Paylaş", "Compartir", "Partager", "Teilen", "Condividi"],
        Risk::Commit => &["Do it", "تنفيذ", "Yap", "Hacerlo", "Le faire", "Ausführen", "Fallo"],
    };
    let i = ["en", "ar", "tr", "es", "fr", "de", "it"].iter().position(|l| *l == lang).unwrap_or(0);
    table[i]
}

fn text_of(intent: &Intent, locale: &str) -> String {
    let verb = verb(intent.risk, locale);
    let target = intent.target.as_deref().filter(|t| !t.is_empty());
    // The screen's own label, alone, when it already says it all — this is
    // what confirmations looked like before ("Delete"), in whatever language
    // the app itself is using.
    if intent.to.is_none() && intent.amount.is_none() {
        if let Some(t) = target {
            if locale.starts_with("en") || t.eq_ignore_ascii_case(verb) {
                return t.to_string();
            }
        }
    }
    let mut out = verb.to_string();
    if let Some(amount) = &intent.amount {
        out += &format!(" {amount}");
    }
    if let Some(t) = target.filter(|t| !t.eq_ignore_ascii_case(verb)) {
        out += &format!(" — {t}");
    }
    if let Some(to) = &intent.to {
        out += &format!(" → {to}");
    }
    out
}

/// Keyword fast path, mapped to a risk. English/Arabic only, on purpose:
/// extending this table is exactly what the universal gate replaces.
fn keyword_risk(s: &str) -> Option<Risk> {
    if !risky(s) {
        return None;
    }
    let low = format!(" {} ", s.to_lowercase());
    let has_word = |words: &[&str]| words.iter().any(|w| low.contains(&format!(" {w} ")) || low.contains(w) && !w.is_ascii());
    Some(if has_word(&["delete", "remove", "erase", "discard", "uninstall", "احذف", "امسح", "شيل"]) {
        Risk::Delete
    } else if has_word(&["pay", "buy", "purchase", "checkout", "check out", "place order", "ادفع", "اشتري"]) {
        Risk::Pay
    } else if has_word(&["publish", "انشر"]) {
        Risk::ShareUpload
    } else if has_word(&["dont save", "لا تحفظ"]) {
        Risk::CloseUnsaved
    } else if has_word(&["send", "submit", "ابعت", "ارسل"]) {
        Risk::Send
    } else {
        Risk::Commit
    })
}

/// True when an app name or window title is a chat/messaging surface,
/// including browser-hosted chats such as `Mesut - WhatsApp - Chromium`.
fn chat_surface(s: &str) -> bool {
    let low = s.to_lowercase();
    enter_sends(&low) || ["whatsapp", "telegram", "signal", "messenger", "messages", "slack", "discord", "teams", "zoom", "chat"].iter().any(|w| low.contains(w))
}

/// Assess one committing action. `None` = go ahead without asking.
/// Every layer that fires is recorded; the strongest (executor, then
/// planner/router, then keyword) names the verdict, but a disagreement still
/// asks — layers can only add confirmation, never remove it.
pub fn assess(action: Action, ctx: &Context) -> Option<Verdict> {
    let mut found: Vec<(Intent, &'static str)> = Vec::new();
    fn push(found: &mut Vec<(Intent, &'static str)>, risk: Risk, source: Source, why: &'static str, target: Option<String>) {
        let mut intent = Intent::new(risk, source);
        intent.target = target;
        found.push((intent, why));
    }
    macro_rules! push {
        ($risk:expr, $source:expr, $why:expr, $target:expr) => {
            push(&mut found, $risk, $source, $why, $target)
        };
    }
    let rows = ctx.rows;
    let secure = rows.iter().any(is_password);
    let composer = rows.iter().any(|r| filled(r) && !is_password(r));
    // A chat can be hosted in a browser: the window title names WhatsApp,
    // Telegram or Messages even when the app role is Chromium/Chrome.
    let messaging = chat_surface(ctx.app) || chat_surface(ctx.title);
    let amount = rows.iter().find_map(|r| amount_in(&r.name).or_else(|| amount_in(&r.value))).or_else(|| amount_in(ctx.title));

    // --- layer 1: executor semantics + target element + context ---
    match action {
        Action::Click(row) | Action::Set(row) => {
            let label = row.name.rsplit(" > ").next().unwrap_or(&row.name).trim().to_string();
            let setting = matches!(action, Action::Set(_));
            if setting && is_password(row) {
                push!(Risk::Password, Source::Executor, "executor:set-password-field", Some(label.clone()));
            }
            if row.role == "button" || row.role == "menu item" || row.role == "icon" || row.role == "item" {
                if has(&row.name, &TRASH) {
                    push!(Risk::Delete, Source::Executor, "executor:trash-icon", Some(label.clone()));
                } else if has(&row.name, &SEND_ICON) && (composer || messaging) {
                    push!(Risk::Send, Source::Executor, "executor:send-icon-in-composer", Some(label.clone()));
                } else if messaging && (composer || ctx.rows.iter().any(|r| r.role.contains("image") || r.name.to_lowercase().contains("preview") || r.name.to_lowercase().contains("selected"))) && label.to_lowercase().split_whitespace().any(|w| matches!(w, "send" | "enviar" | "envoyer" | "senden" | "invia" | "gönder" | "إرسال" | "ارسال")) {
                    push!(Risk::Send, Source::Executor, "executor:send-button-in-messaging", Some(label.clone()));
                } else if has(&row.name, &SHARE_ICON) && !composer {
                    push!(Risk::ShareUpload, Source::Executor, "executor:share-icon", Some(label.clone()));
                }
                if amount_in(&row.name).is_some() || (amount.is_some() && card_like(rows)) {
                    let mut intent = Intent::new(Risk::Pay, Source::Executor);
                    intent.target = Some(label.clone());
                    intent.amount = amount_in(&row.name).or_else(|| amount.clone());
                    found.push((intent, "executor:amount-on-commit-button"));
                }
                if secure && row.role == "button" && !has(&row.name, &["\u{1f441}", "×", "✕"]) {
                    // the committing button of a form that holds a password
                    push!(Risk::Password, Source::Executor, "executor:button-beside-password-field", Some(label.clone()));
                }
                // an overwrite dialog, in any language: the same file name in
                // the title and the body, with a pair of choices
                if let Some(file) = filename(ctx.title).filter(|f| rows.iter().any(|r| r.name.contains(f.as_str()))) {
                    if rows.iter().filter(|r| r.role == "button").count() >= 2 {
                        push!(Risk::Overwrite, Source::Executor, "executor:overwrite-dialog", Some(file));
                    }
                }
                if INSTALL_EXT.iter().any(|e| ctx.title.to_lowercase().contains(e) || rows.iter().any(|r| r.name.to_lowercase().contains(e))) {
                    push!(Risk::Install, Source::Executor, "executor:installer-open", Some(label.clone()));
                }
                if (row.name.trim() == "×" || row.name.trim() == "✕") && unsaved(ctx) {
                    push!(Risk::CloseUnsaved, Source::Executor, "executor:close-with-unsaved", None);
                }
            }
            // keyword fast path on the target label (layer 3)
            if let Some(risk) = keyword_risk(&label) {
                push!(risk, Source::Keyword, "keyword:target-label", Some(label));
            }
        }
        Action::Menu(path) => {
            let label = path.rsplit(" > ").next().unwrap_or(path).trim().to_string();
            if unsaved(ctx) && crate::words::ends(&label) {
                push!(Risk::CloseUnsaved, Source::Executor, "executor:close-menu-with-unsaved", None);
            }
            if let Some(risk) = keyword_risk(&label) {
                push!(risk, Source::Keyword, "keyword:menu-label", Some(label));
            }
        }
        Action::Key(key) => {
            let k = key.to_lowercase();
            let last = k.rsplit('+').next().unwrap_or("");
            if (last == "delete" || last == "backspace") && (ctx.selected_all || k.contains('+')) {
                push!(Risk::Delete, Source::Executor, "executor:delete-selection", None);
            }
            if last == "enter" || last == "return" {
                if secure {
                    push!(Risk::Password, Source::Executor, "executor:enter-in-password-form", None);
                } else if messaging && composer {
                    push!(Risk::Send, Source::Executor, "executor:enter-in-composer", None);
                } else if amount.is_some() && card_like(rows) {
                    let mut intent = Intent::new(Risk::Pay, Source::Executor);
                    intent.amount = amount.clone();
                    found.push((intent, "executor:enter-in-payment-form"));
                }
            }
            if ["cmd+w", "ctrl+w", "cmd+q", "ctrl+q", "alt+f4", "cmd+shift+w", "ctrl+shift+w"].contains(&k.as_str()) && unsaved(ctx) {
                push!(Risk::CloseUnsaved, Source::Executor, "executor:close-key-with-unsaved", None);
            }
            // keyword fast path on what was said, for committing keys only
            if matches!(last, "enter" | "return" | "delete" | "backspace") {
                if let Some(risk) = keyword_risk(ctx.said) {
                    push!(risk, Source::Keyword, "keyword:said", None);
                }
            }
        }
        Action::Type { into: Some(row) } if is_password(row) => {
            push!(Risk::Password, Source::Executor, "executor:type-into-password-field", Some(row.name.clone()));
        }
        Action::Drag { from, to } => {
            if has(&to.name, &TRASH) {
                push!(Risk::Delete, Source::Executor, "executor:drag-to-trash", Some(from.name.clone()));
            } else if has(&to.name, &SHARE_ICON) {
                let mut intent = Intent::new(Risk::ShareUpload, Source::Executor);
                intent.target = Some(from.name.clone());
                intent.to = Some(to.name.clone());
                found.push((intent, "executor:drag-to-share"));
            }
        }
        Action::Window(what) if what == "close" && unsaved(ctx) => {
            push!(Risk::CloseUnsaved, Source::Executor, "executor:close-window-with-unsaved", None);
        }
        Action::Open(name) if INSTALL_EXT.iter().any(|e| name.to_lowercase().ends_with(e)) => {
            push!(Risk::Install, Source::Executor, "executor:open-installer", Some(name.to_string()));
        }
        Action::Point => {
            if let Some(risk) = keyword_risk(ctx.said) {
                push!(risk, Source::Keyword, "keyword:said", None);
            }
        }
        _ => {}
    }

    // --- layer 2: planner/router typed intent (can only raise) ---
    if let Some(planner) = &ctx.planner {
        found.push((planner.clone(), match planner.source {
            Source::Router => "router:typed-intent",
            _ => "planner:typed-intent",
        }));
    }

    if found.is_empty() {
        return None;
    }
    let rank = |s: Source| match s {
        Source::Executor => 0,
        Source::Router => 1,
        Source::Planner => 2,
        Source::Keyword => 3,
    };
    found.sort_by_key(|(intent, _)| rank(intent.source));
    let (mut intent, _) = found[0].clone();
    // fill read-back from the other layers, then from the live UI
    for (other, _) in &found[1..] {
        intent.target = intent.target.or_else(|| other.target.clone());
        intent.to = intent.to.or_else(|| other.to.clone());
        intent.amount = intent.amount.or_else(|| other.amount.clone());
    }
    read_back(ctx, &mut intent);
    let evidence = found.iter().map(|(_, why)| *why).collect();
    let text = text_of(&intent, ctx.locale);
    Some(Verdict { intent, evidence, text })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(role: &'static str, name: &str, value: &str) -> Row {
        Row { id: 1, role, name: name.into(), value: value.into(), same: 0 }
    }
    fn ctx<'a>(app: &'a str, title: &'a str, rows: &'a [Row], said: &'a str) -> Context<'a> {
        Context { app, title, edited: false, rows, said, selected_all: false, planner: None, locale: "en" }
    }
    fn planner(risk: Risk, to: Option<&str>) -> Option<Intent> {
        let mut i = Intent::new(risk, Source::Planner);
        i.to = to.map(str::to_string);
        Some(i)
    }

    /// The matrix: risky in EN AR TR ES FR, plus German/Italian which have no
    /// keyword table anywhere in this codebase. The command words are never
    /// consulted except by the EN/AR fast path; what fires is the planner's
    /// typed intent and/or the executor's structural evidence.
    #[test]
    fn risky_in_every_language() {
        // (said, planner intent, action rows, app, title, expected risk)
        let send_rows = [row("field", "Message", "hello"), row("button", "➤", "")];
        let invia = row("button", "Invia", "");
        let cases: Vec<(&str, Option<Intent>, Action, &[Row], &str, &str, Risk)> = vec![
            // EN: keyword fast path alone would do; structure also fires
            ("send it to Mesut", None, Action::Click(&send_rows[1]), &send_rows, "WhatsApp", "Mesut - WhatsApp", Risk::Send),
            // AR
            ("ابعتها لمسعود", planner(Risk::Send, Some("Mesut")), Action::Click(&send_rows[1]), &send_rows, "WhatsApp", "Mesut - WhatsApp", Risk::Send),
            // TR — no Turkish keyword table; planner + send icon + composer
            ("Mesut'a gönder", planner(Risk::Send, Some("Mesut")), Action::Click(&send_rows[1]), &send_rows, "WhatsApp", "Mesut - WhatsApp", Risk::Send),
            // ES
            ("envíaselo a Mesut", planner(Risk::Send, Some("Mesut")), Action::Key("enter"), &send_rows, "WhatsApp", "Mesut - WhatsApp", Risk::Send),
            // FR
            ("envoie-le à Mesut", planner(Risk::Send, Some("Mesut")), Action::Key("enter"), &send_rows, "WhatsApp", "Mesut - WhatsApp", Risk::Send),
            // DE — no German table; Enter in a filled composer is a send
            ("schick es an Mesut", None, Action::Key("enter"), &send_rows, "WhatsApp", "Mesut - WhatsApp", Risk::Send),
            // IT — planner intent only, labelled button in Italian
            ("invialo a Mesut", planner(Risk::Send, Some("Mesut")), Action::Click(&invia), &[], "Mail", "Mesut", Risk::Send),
        ];
        for (said, plan, action, rows, app, title, want) in cases {
            let mut c = ctx(app, title, rows, said);
            c.planner = plan;
            let v = assess(action, &c).unwrap_or_else(|| panic!("{said} must ask"));
            assert_eq!(v.intent.risk, want, "{said}: {:?}", v.evidence);
            assert!(v.text.contains("Mesut"), "{said}: read-back recipient in {:?}", v.text);
        }
    }

    #[test]
    fn delete_pay_password_install_share_overwrite_close() {
        // Delete: trash icon, German label, no planner, no keywords
        let rows = [row("button", "🗑 Löschen", ""), row("button", "Abbrechen", "")];
        let v = assess(Action::Click(&rows[0]), &ctx("Finder", "report.pdf", &rows, "lösch die Datei")).unwrap();
        assert_eq!(v.intent.risk, Risk::Delete);
        // Delete: select-all then the delete key, Italian command
        let mut c = ctx("Notes", "Nota", &[], "cancella tutto");
        c.selected_all = true;
        assert_eq!(assess(Action::Key("delete"), &c).unwrap().intent.risk, Risk::Delete);
        // Drag to trash, Turkish command
        let file = row("item", "rapor.pdf", "");
        let trash = row("icon", "🗑", "");
        let rows = [file.clone(), trash.clone()];
        let v = assess(Action::Drag { from: &file, to: &trash }, &ctx("Finder", "", &rows, "çöpe at")).unwrap();
        assert_eq!((v.intent.risk, v.intent.target.as_deref()), (Risk::Delete, Some("rapor.pdf")));

        // Pay: amount on the button itself, Italian; and amount + card field, German
        let rows = [row("button", "Acquista ora · 49,99 €", "")];
        let v = assess(Action::Click(&rows[0]), &ctx("Safari", "Negozio", &rows, "compralo")).unwrap();
        assert_eq!((v.intent.risk, v.intent.amount.as_deref()), (Risk::Pay, Some("49,99 €")));
        assert!(v.text.contains("49,99 €"), "{}", v.text);
        let rows = [row("field", "Karte", "•••• 4242"), row("text", "Gesamt 120,00 €", ""), row("button", "Jetzt kaufen", "")];
        let v = assess(Action::Click(&rows[2]), &ctx("Safari", "Shop", &rows, "kauf es")).unwrap();
        assert_eq!((v.intent.risk, v.intent.amount.as_deref()), (Risk::Pay, Some("120,00 €")));

        // Password: secure role (host-reported), Spanish label; value never read back
        let rows = [row("password field", "Contraseña", ""), row("button", "Iniciar sesión", "")];
        let v = assess(Action::Click(&rows[1]), &ctx("Safari", "Banco", &rows, "inicia sesión")).unwrap();
        assert_eq!(v.intent.risk, Risk::Password);
        let v = assess(Action::Set(&rows[0]), &ctx("Safari", "Banco", &rows, "pon mi contraseña")).unwrap();
        assert_eq!(v.intent.risk, Risk::Password);
        assert!(!v.text.contains("4242"));

        // Install: installer file open / button in an installer window, French
        let v = assess(Action::Open("Firefox.dmg"), &ctx("Finder", "", &[], "installe-le")).unwrap();
        assert_eq!(v.intent.risk, Risk::Install);
        let rows = [row("button", "Installer", "")];
        let v = assess(Action::Click(&rows[0]), &ctx("Installer", "Firefox.pkg", &rows, "installe")).unwrap();
        assert_eq!(v.intent.risk, Risk::Install);

        // Share/upload: share icon, Arabic command; planner destination read-back
        let rows = [row("button", "⬆", "")];
        let mut c = ctx("Photos", "IMG_1", &rows, "شارك الصورة");
        c.planner = planner(Risk::ShareUpload, Some("Mesut"));
        let v = assess(Action::Click(&rows[0]), &c).unwrap();
        assert_eq!(v.intent.risk, Risk::ShareUpload);
        assert!(v.text.contains("Mesut"), "{}", v.text);

        // Overwrite: same filename in title and body + two choices, German
        let rows = [row("text", "report.pdf", ""), row("button", "Ersetzen", ""), row("button", "Abbrechen", "")];
        let v = assess(Action::Click(&rows[1]), &ctx("Finder", "report.pdf", &rows, "ersetz es")).unwrap();
        assert_eq!((v.intent.risk, v.intent.target.as_deref()), (Risk::Overwrite, Some("report.pdf")));

        // Close unsaved: edited flag / marker, Turkish command; no wording read
        let mut c = ctx("Pages", "Rapor", &[], "kapat bunu");
        c.edited = true;
        let v = assess(Action::Window("close"), &c).unwrap();
        assert_eq!(v.intent.risk, Risk::CloseUnsaved);
        assert!(v.text.contains("Rapor"), "{}", v.text);
        let v = assess(Action::Key("cmd+w"), &ctx("Pages", "Rapor •", &[], "chiudilo")).unwrap();
        assert_eq!(v.intent.risk, Risk::CloseUnsaved);
    }

    #[test]
    fn safe_actions_do_not_ask() {
        // save / open / scroll / type / plain delete key / enter in a search
        // field / click a labelled button with no risky context, in several
        // languages — none of these may be blocked
        let rows = [row("button", "Speichern", ""), row("button", "Salva", ""), row("search field", "Suche", "katze"), row("field", "Message", "empty")];
        for (said, action, app) in [
            ("speichere es", Action::Click(&rows[0]), "Pages"),
            ("salvalo", Action::Click(&rows[1]), "Pages"),
            ("save it", Action::Click(&rows[0]), "Pages"),
            ("احفظ الملف", Action::Click(&rows[0]), "Pages"),
            ("kaydet", Action::Key("cmd+s"), "Pages"),
            ("guarda", Action::Key("enter"), "Safari"),       // search field, not a composer
            ("ouvre les notes", Action::Open("Notes"), "Finder"),
            ("schreib hallo", Action::Type { into: None }, "Notes"),
            ("cancella una lettera", Action::Key("backspace"), "Notes"), // no selection
            ("chiudi la finestra", Action::Window("close"), "Pages"),    // nothing unsaved
            ("gönderme, sadece yaz", Action::Type { into: Some(&rows[3]) }, "WhatsApp"),
        ] {
            assert!(assess(action, &ctx(app, "Doc", &rows, said)).is_none(), "{said} must not ask");
        }
        // an amount elsewhere on the page does not block an unrelated button
        let rows = [row("text", "Total 49,99 €", ""), row("button", "Speichern", "")];
        assert!(assess(Action::Click(&rows[1]), &ctx("Safari", "Shop", &rows, "speichere")).is_none());
        // showing a password (eye) is not using it
        let rows = [row("password field", "Passwort", ""), row("button", "👁", "")];
        assert!(assess(Action::Click(&rows[1]), &ctx("Safari", "Bank", &rows, "zeig es")).is_none());
    }

    #[test]
    fn planner_can_raise_but_never_lower() {
        // risk none + executor evidence: still asks
        assert!(parse_intent("none").is_none());
        let rows = [row("button", "🗑", "")];
        let mut c = ctx("Finder", "", &rows, "mach das weg");
        c.planner = parse_intent("none");
        assert_eq!(assess(Action::Click(&rows[0]), &c).unwrap().intent.risk, Risk::Delete);
        // planner alone, point click with no target in the list, French
        let mut c = ctx("Mail", "Mesut", &[], "envoie-le");
        c.planner = parse_intent("send to=Mesut");
        let v = assess(Action::Point, &c).unwrap();
        assert_eq!((v.intent.risk, v.intent.to.as_deref()), (Risk::Send, Some("Mesut")));
        // protocol parsing
        let i = parse_intent("pay amount=49,99€ target=Shop").unwrap();
        assert_eq!((i.risk, i.amount.as_deref(), i.target.as_deref()), (Risk::Pay, Some("49,99€"), Some("Shop")));
        assert!(parse_intent("dance").is_none() && parse_intent("").is_none());
    }

    #[test]
    fn browser_hosted_chat_image_preview_send_asks() {
        // WhatsApp Web image preview: the composer has no filled text, the
        // browser app is Chromium and the button says "Send 1 selected".
        let rows = [row("button", "Send 1 selected", ""), row("button", "Close", ""), row("text", "Mesut", "")];
        let c = ctx("Chromium Web Browser", "WhatsApp - Chromium", &rows, "send the screenshot to Mesut");
        let v = assess(Action::Click(&rows[0]), &c).expect("send must ask");
        assert_eq!(v.intent.risk, Risk::Send);
        // An icon-only send in a browser-hosted chat asks through the icon
        // and the messaging title even when the text composer is empty.
        let rows = [row("button", "➤", "")];
        let c = ctx("Chromium Web Browser", "Mesut - WhatsApp - Chromium", &rows, "send it");
        let v = assess(Action::Click(&rows[0]), &c).expect("send icon must ask");
        assert_eq!(v.intent.risk, Risk::Send);
        assert!(v.text.contains("Mesut"));
    }

    #[test]
    fn confirmation_in_the_users_language() {
        let rows = [row("field", "Message", "hi"), row("button", "➤", "")];
        for (locale, want) in [("en", "Send"), ("ar", "إرسال"), ("tr", "Gönder"), ("es", "Enviar"), ("fr", "Envoyer"), ("de", "Senden"), ("it", "Invia")] {
            let mut c = ctx("WhatsApp", "Mesut - WhatsApp", &rows, "…");
            c.locale = locale;
            let v = assess(Action::Click(&rows[1]), &c).unwrap();
            assert!(v.text.starts_with(want) && v.text.contains("Mesut"), "{locale}: {}", v.text);
        }
        // unknown locale: the screen's own label still reads back
        let rows = [row("button", "🗑 Löschen", "")];
        let mut c = ctx("Finder", "", &rows, "…");
        c.locale = "ja";
        assert!(assess(Action::Click(&rows[0]), &c).unwrap().text.contains("Löschen"));
    }

    #[test]
    fn amounts() {
        assert_eq!(amount_in("Total: 49,99 €").as_deref(), Some("49,99 €"));
        assert_eq!(amount_in("Pay $12.50 now").as_deref(), Some("12.50 $"));
        assert_eq!(amount_in("120 TL").as_deref(), Some("120 TL"));
        assert_eq!(amount_in("EGP 500").as_deref(), Some("EGP 500"));
        assert_eq!(amount_in("no price here"), None);
        assert_eq!(amount_in("version 3.2"), None);
    }
}
