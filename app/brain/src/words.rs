//! Prompts, the list of what is on the screen, and the model's answers.
//! The prompts and the list must stay the same as in training (train/omni_train.py, train/omni_data.py).
use crate::net::Hint;
use std::collections::HashMap;

pub const HEAD: &str = "<|im_start|>system\nYou control the computer. Answer only with actions.<|im_end|>\n<|im_start|>user\n";
pub const SAID: &str = "The person said:";
pub const ANSWER: &str = "<|im_end|>\n<|im_start|>assistant\n<think></think>";
pub const WRITER: &str = "You write text that is typed straight into the app the person has open. Reply with only that text, with no introduction, no explanation and no markdown. Use exactly what the person gave you and keep it short. Lists have one item per line. Emails start with the greeting and end with a short closing. Never invent names, times or facts; leave them out.";
/// Picture sizes in blocks of 32x32, as in training: the whole screen, then a close-up.
pub const LOOK: u32 = 600;
pub const CLOSE: u32 = 200;
pub const CLOSE_GROW: f64 = 1.6;
pub const CLOSE_PART: f64 = 0.3;

pub fn safe(s: &str) -> String {
    s.replace('<', "(").replace('|', "/")
}
pub fn list_prompt(list: &str) -> String {
    format!("{HEAD}On screen:\n{}\n\n{SAID}", list.replace('<', "("))
}
pub fn picture_prompt(mark: &str) -> String {
    format!("{HEAD}{mark}\n{SAID}")
}
/// `what`: the words of the person, or the mark that stands for their voice.
pub fn write_prompt(what: &str) -> String {
    format!("<|im_start|>system\n{WRITER}<|im_end|>\n<|im_start|>user\n{what}{ANSWER}")
}
pub fn tell_prompt(mark: &str, what: &str) -> String {
    format!("<|im_start|>user\n{mark}\n{what}{ANSWER}")
}

/// A question that is answered from search results.
pub fn found_prompt(found: &str, what: &str) -> String {
    format!("<|im_start|>user\nSearch results:\n\n{found}\n\nAnswer this question from the search results, in one or two short sentences. Say so if they do not tell.\n{what}{ANSWER}")
}

/// The picture size used in training: sides are multiples of 32 and at most `most` blocks.
pub fn fit(w: f64, h: f64, most: u32, grow: f64) -> (u32, u32) {
    let s = grow.min((most as f64 * 1024.0 / (w * h)).sqrt());
    let side = |x: f64| ((x * s / 32.0).round_ties_even() as u32).max(2);
    let (mut a, mut b) = (side(w), side(h));
    while a * b > most {
        if a as f64 / b as f64 > w / h { a -= 1 } else { b -= 1 }
    }
    while a * b < 64 {
        a += 1;
        b += 1;
    }
    (a * 32, b * 32)
}

// ---------- the list of what is on the screen ----------

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Item {
    pub id: u64,
    /// button, field, checkbox, search field, link, tab, menu item, item, text, icon, slider or dropdown
    pub role: &'static str,
    pub name: String,
    pub value: String,
}
#[derive(Clone, Debug, Default)]
pub struct Screen {
    pub app: String,
    /// the front window title, for finding a tab by name
    pub title: String,
    pub items: Vec<Item>,
    /// "File > New Window"
    pub menus: Vec<String>,
    /// the programs shown to the model (open ones first)
    pub apps: Vec<String>,
    /// every installed program, for "open ..." without the model
    pub all_apps: Vec<String>,
    /// "sheet Budget | selected F2 | data A1:D12 | ..." in spreadsheets
    pub sheet: Option<String>,
    pub size: (f64, f64),
    pub scale: f64,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    pub id: u64,
    pub role: &'static str,
    pub name: String,
    pub value: String,
    /// how many other things have the same name
    pub same: u32,
}
#[derive(Clone, Debug, Default)]
pub struct List {
    pub text: String,
    /// rows[0] is row 001
    pub rows: Vec<Row>,
}

const COMMON_MENUS: [&str; 30] = [
    "File > New Window", "File > New Folder", "File > Print...", "File > Export...", "File > Open...", "File > Save As...", "File > New Note", "File > New Message", "File > New Event", "File > Duplicate",
    "File > Rename...", "File > Share...", "View > Zoom In", "View > Zoom Out", "View > Enter Full Screen", "View > Show Sidebar", "View > as List", "View > as Icons", "Window > Minimize", "Window > Close Window",
    "Edit > Emoji & Symbols", "Playback > Play", "Playback > Next", "Playback > Previous", "Format > Bold", "Format > Italic", "History > Show All History", "Bookmarks > Bookmark This Page", "Tools > Word Count", "Go > Downloads",
];
const MOST_MENUS: usize = 16;
const MOST_THINGS: usize = 90;
const MOST_APPS: usize = 24;

pub fn tidy(s: &str) -> String {
    let s = s.replace('\u{2026}', "...");
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() > 40 { s.chars().take(40).collect::<String>().trim().to_string() } else { s }
}

/// Are these words about this menu? "turn on the line numbers" is about "View > Line Numbers".
fn about(words: &str, menu: &str) -> bool {
    let name = plain_words(menu.rsplit(" > ").next().unwrap_or(menu));
    name.len() > 4 && name.split_whitespace().all(|w| words.contains(&format!(" {w} ")))
}
pub fn make_list(screen: &Screen) -> List {
    make_list_for(screen, "")
}
/// `words`: what the person said. The menus they speak about are always on the list.
pub fn make_list_for(screen: &Screen, words: &str) -> List {
    let words = plain_words(words);
    let mut rows: Vec<Row> = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut add = |id: u64, role: &'static str, name: &str, value: &str| -> bool {
        let name = tidy(name);
        if name.is_empty() {
            return false;
        }
        let key = format!("{role} {}", name.to_lowercase());
        if let Some(&i) = seen.get(&key) {
            rows[i].same += 1;
            return false;
        }
        seen.insert(key, rows.len());
        rows.push(Row { id, role, name, value: value.to_string(), same: 0 });
        true
    };
    // the menus people use most come first when there are too many, but they keep their order
    let rank = |m: &str| if about(&words, m) { 0 } else { COMMON_MENUS.iter().position(|c| c.eq_ignore_ascii_case(m)).map_or(99, |i| i + 1) };
    let mut menus: Vec<(usize, usize, String)> = screen.menus.iter().enumerate().map(|(i, m)| (rank(&tidy(m)), i, tidy(m))).collect();
    menus.sort();
    menus.truncate(MOST_MENUS);
    menus.sort_by_key(|m| m.1);
    for (_, _, m) in &menus {
        add(0, "menu", m, "");
    }
    let mut n = 0;
    for x in &screen.items {
        if n < MOST_THINGS && add(x.id, x.role, &x.name, &x.value) {
            n += 1;
        }
    }
    for a in screen.apps.iter().take(MOST_APPS) {
        add(0, "app", a, "");
    }
    let mut text = screen.sheet.as_ref().map(|s| format!("{s}\n")).unwrap_or_default();
    for (i, r) in rows.iter().enumerate() {
        if i > 0 {
            text.push('\n');
        }
        text += &format!("{:03} {} {}", i + 1, r.role, r.name);
        let v = tidy(&r.value);
        if !v.is_empty() && ["slider", "checkbox", "dropdown", "field"].contains(&r.role) {
            text.push(' ');
            text += &v;
        }
    }
    List { text, rows }
}

// ---------- the model's answer ----------

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum How {
    Click,
    Double,
    Right,
    Show,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum To {
    Row(usize),
    /// parts of the picture, 0 to 1
    Point(f64, f64),
}
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Click(How, To),
    Drag(To, To),
    /// up, down, left, right, top or bottom; how far
    Scroll(String, u32),
    Type(String),
    Key(String, u32),
    Set(usize, String),
    Cell(String),
    Window(String),
    Next(String),
    Write,
    Tell,
    Look,
    Wait,
    Unknown(String),
}

fn three(s: &str) -> Option<usize> {
    if s.len() == 3 && s.bytes().all(|b| b.is_ascii_digit()) { s.parse().ok() } else { None }
}
fn point(a: usize, b: usize) -> To {
    To::Point((a as f64 + 0.5) / 1000.0, (b as f64 + 0.5) / 1000.0)
}
fn is_cell(s: &str) -> bool {
    let one = |p: &str| {
        let letters = p.bytes().take_while(|b| b.is_ascii_alphabetic()).count();
        !p.is_empty() && letters <= 3 && p.len() - letters <= 7 && p.bytes().skip(letters).all(|b| b.is_ascii_digit())
    };
    let mut parts = s.split(':');
    matches!((parts.next(), parts.next(), parts.next()), (Some(a), b, None) if one(a) && b.is_none_or(one))
}

pub fn parse_line(line: &str) -> Step {
    let l = line.trim();
    let (verb, rest) = l.split_once(' ').unwrap_or((l, ""));
    let parts: Vec<&str> = rest.split(' ').filter(|p| !p.is_empty()).collect();
    let numbers: Option<Vec<usize>> = parts.iter().map(|p| three(p)).collect();
    let unknown = || Step::Unknown(l.to_string());
    let how = match verb {
        "click" => Some(How::Click),
        "double" => Some(How::Double),
        "right" => Some(How::Right),
        "show" => Some(How::Show),
        _ => None,
    };
    if let Some(how) = how {
        return match numbers.as_deref() {
            Some([r]) => Step::Click(how, To::Row(*r)),
            Some([x, y]) => Step::Click(how, point(*x, *y)),
            _ => unknown(),
        };
    }
    match verb {
        "drag" => match numbers.as_deref() {
            Some([a, b]) => Step::Drag(To::Row(*a), To::Row(*b)),
            Some([a, b, c, d]) => Step::Drag(point(*a, *b), point(*c, *d)),
            _ => unknown(),
        },
        "scroll" => match parts.as_slice() {
            [way @ ("top" | "bottom")] => Step::Scroll(way.to_string(), 0),
            [way @ ("up" | "down" | "left" | "right")] => Step::Scroll(way.to_string(), 5),
            [way @ ("up" | "down" | "left" | "right"), n] => n.parse::<u32>().map(|n| Step::Scroll(way.to_string(), n.min(60))).unwrap_or_else(|_| unknown()),
            _ => unknown(),
        },
        "type" if !rest.is_empty() => Step::Type(rest.to_string()),
        "key" => match parts.as_slice() {
            [k] => Step::Key(k.to_lowercase(), 1),
            [k, n] => n.parse::<u32>().map(|n| Step::Key(k.to_lowercase(), n.clamp(1, 50))).unwrap_or_else(|_| unknown()),
            _ => unknown(),
        },
        "set" => match rest.split_once(' ') {
            Some((r, v)) if three(r).is_some() && !v.trim().is_empty() => Step::Set(three(r).unwrap(), v.trim().to_string()),
            _ => unknown(),
        },
        "cell" if is_cell(rest) => Step::Cell(rest.to_uppercase()),
        "window" if ["left", "right", "full", "minimize", "close", "next"].contains(&rest) => Step::Window(rest.to_string()),
        "next" if !rest.is_empty() => Step::Next(rest.to_string()),
        "write" if rest.is_empty() => Step::Write,
        "tell" if rest.is_empty() => Step::Tell,
        "look" if rest.is_empty() => Step::Look,
        "wait" if rest.is_empty() => Step::Wait,
        _ => unknown(),
    }
}
pub fn parse(answer: &str) -> Vec<Step> {
    answer.lines().filter(|l| !l.trim().is_empty()).take(24).map(parse_line).collect()
}

// ---------- keys: the names the model uses -> what each system presses ----------

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Platform {
    Mac,
    Windows,
    Linux,
}

pub fn shortcut(key: &str, platform: Platform) -> String {
    let mac = platform == Platform::Mac;
    let named = match key {
        "copy" => ("cmd+c", "ctrl+c"),
        "paste" => ("cmd+v", "ctrl+v"),
        "cut" => ("cmd+x", "ctrl+x"),
        "undo" => ("cmd+z", "ctrl+z"),
        "redo" => ("cmd+shift+z", "ctrl+y"),
        "save" => ("cmd+s", "ctrl+s"),
        "selectall" => ("cmd+a", "ctrl+a"),
        "find" => ("cmd+f", "ctrl+f"),
        "newtab" => ("cmd+t", "ctrl+t"),
        "address" => ("cmd+l", "ctrl+l"),
        "closetab" => ("cmd+w", "ctrl+w"),
        "tab1" => ("cmd+1", "ctrl+1"),
        "tab2" => ("cmd+2", "ctrl+2"),
        "tab3" => ("cmd+3", "ctrl+3"),
        "tab4" => ("cmd+4", "ctrl+4"),
        "tab5" => ("cmd+5", "ctrl+5"),
        "tab6" => ("cmd+6", "ctrl+6"),
        "tab7" => ("cmd+7", "ctrl+7"),
        "tab8" => ("cmd+8", "ctrl+8"),
        "tab9" => ("cmd+9", "ctrl+9"),
        "nexttab" => ("ctrl+tab", "ctrl+tab"),
        "prevtab" => ("ctrl+shift+tab", "ctrl+shift+tab"),
        "back" => ("cmd+[", "alt+left"),
        "forward" => ("cmd+]", "alt+right"),
        "reload" => ("cmd+r", "ctrl+r"),
        "bold" => ("cmd+b", "ctrl+b"),
        "italic" => ("cmd+i", "ctrl+i"),
        "filldown" => ("cmd+d", "ctrl+d"),
        "fillright" => ("cmd+r", "ctrl+r"),
        "deleterow" | "deletecolumn" => ("cmd+-", "ctrl+-"),
        "insertrow" | "insertcolumn" => ("cmd+shift+=", "ctrl+shift+="),
        "currency" => ("ctrl+shift+4", "ctrl+shift+4"),
        "percent" => ("ctrl+shift+5", "ctrl+shift+5"),
        "center" => ("cmd+e", "ctrl+e"),
        other => (other, other),
    };
    let k = if mac { named.0 } else { named.1 };
    let one = |p: &str| -> String {
        match p {
            "control" => "ctrl",
            "command" => "cmd",
            "option" => "alt",
            "windows" | "super" => "win",
            "return" => "enter",
            "esc" => "escape",
            p => p,
        }
        .to_string()
    };
    k.split('+').map(one).map(|p| if mac && p == "win" { "cmd".into() } else if !mac && p == "cmd" { "ctrl".into() } else { p }).collect::<Vec<_>>().join("+")
}
/// The keys that open "go to cell" in each spreadsheet program.
pub fn cell_keys(app: &str, platform: Platform) -> &'static str {
    let a = app.to_lowercase();
    if a.contains("excel") { "ctrl+g" } else if a.contains("calc") || a.contains("libreoffice") { "ctrl+shift+t" } else if platform == Platform::Mac { "cmd+j" } else { "ctrl+j" }
}
/// How long a spreadsheet program needs after these keys until it takes the name of the cell, in milliseconds.
pub fn cell_wait(app: &str) -> u64 {
    if cell_keys(app, Platform::Linux) == "ctrl+shift+t" { 120 } else { 300 }
}
/// In these apps enter sends the message, so new lines are written with shift+enter.
pub fn enter_sends(app: &str) -> bool {
    let a = app.to_lowercase();
    ["messages", "slack", "discord", "whatsapp", "telegram", "signal", "microsoft teams", "teams", "messenger", "claude", "chatgpt", "zoom"].iter().any(|c| a.starts_with(c))
}

// ---------- things that are asked about first ----------

const VERBS: [&str; 49] = [
    "open", "launch", "start", "click", "double", "right", "press", "hit", "tap", "type", "write", "enter", "scroll", "go", "save", "select", "copy", "paste", "cut", "undo", "redo", "close", "minimize", "maximize", "move", "drag", "put", "set", "turn", "switch", "search", "find",
    "draw", "circle", "point", "show", "tell", "read", "make", "add", "delete", "clear", "play", "pause", "choose", "check", "work", "calculate", "look",
];
/// The action that a word stands for: "open", and also "opened", which is often heard instead.
pub(crate) fn verb(word: &str) -> Option<&'static str> {
    let is = |w: &str| VERBS.iter().find(|v| **v == w).copied();
    is(word).or_else(|| word.strip_suffix("ed").and_then(is)).or_else(|| word.strip_suffix('d').filter(|w| w.ends_with('e')).and_then(is))
}
/// Does this step write something? Its words stay together.
pub(crate) fn writes(part: &str) -> bool {
    let part = part.to_lowercase();
    ["type", "write", "make", "draft", "compose", "search", "tell", "note"].iter().any(|v| part.starts_with(v) || part.contains(&format!(" {v} ")))
}
/// Splits a long request into its steps: "open notes, then type hi and then save it". Words that should be typed or written
/// stay together unless "then" and a new action follow.
pub fn steps_in(said: &str) -> Vec<String> {
    steps_at(said).into_iter().map(|p| p.1).collect()
}
/// The steps and where each of them begins.
pub(crate) fn steps_at(said: &str) -> Vec<(usize, String)> {
    let lower = said.to_lowercase();
    if lower.len() != said.len() {
        return vec![(0, said.trim().into())]; // places in the two texts would not match
    }
    let acts = |s: &str| s.split(|c: char| !c.is_alphanumeric()).find(|w| !w.is_empty()).is_some_and(|w| VERBS.contains(&w));
    let (mut out, mut from, mut at): (Vec<(usize, String)>, usize, usize) = (vec![], 0, 0);
    while at < said.len() {
        let rest = &lower[at..];
        // the longest way to say it comes first
        let gap = [", and then ", "; and then ", ". and then ", " and then ", ", then ", "; then ", ". then ", " then ", " and after that ", ". after that ", ", after that ", ". finally ", ", and finally ", ", finally ", " and finally ", ", and ", "; ", ", "].into_iter().find(|g| rest.starts_with(g));
        let Some(g) = gap else {
            at += rest.chars().next().map_or(1, char::len_utf8);
            continue;
        };
        let part = lower[from..at].trim();
        let words = writes(part);
        let strong = g.contains("then") || g.contains("after that") || g.contains("finally");
        let next = rest[g.len()..].trim_start_matches(|c: char| !c.is_alphanumeric());
        if !part.is_empty() && acts(next) && (strong || !words) {
            out.push((from, said[from..at].trim().into()));
            from = at + g.len();
        }
        at += g.len() - 1; // the blank at the end may begin the next gap
    }
    out.push((from, said[from..].trim().into()));
    out.retain(|p| !p.1.is_empty());
    out
}
/// Arabic as people type and say it, made one way for matching only (never shown):
/// no diacritics or tatweel, Arabic-Indic digits as ASCII, إ/أ/آ as ا, ة as ه, ى as ي.
fn normalize_arabic(s: &str) -> String {
    s.chars().filter_map(|c| match c {
        '\u{640}' | '\u{64b}'..='\u{65f}' | '\u{670}' | '\u{6d6}'..='\u{6dc}' | '\u{6df}'..='\u{6e4}' | '\u{6e7}' | '\u{6e8}' | '\u{6ea}'..='\u{6ed}' => None,
        '\u{660}'..='\u{669}' => char::from_digit(c as u32 - 0x660, 10),
        '\u{6f0}'..='\u{6f9}' => char::from_digit(c as u32 - 0x6f0, 10),
        'إ' | 'أ' | 'آ' | 'ٱ' => Some('ا'),
        'ة' => Some('ه'),
        'ى' | 'ئ' => Some('ي'),
        'ؤ' => Some('و'),
        _ => Some(c),
    }).collect()
}
fn plain_words(s: &str) -> String {
    let s: String = normalize_arabic(&s.to_lowercase()).chars().filter(|c| !matches!(c, '\'' | '\u{2019}')).map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
    format!(" {} ", s.split_whitespace().collect::<Vec<_>>().join(" "))
}
/// A word of `s` (from plain_words) is one of these Arabic stems, with what Arabic
/// sticks on: و/ف in front ("واحذف"), a pronoun or ي/وا behind ("احذفها", "ابعتي").
/// The suffix list keeps look-alikes out: "انشراح" is not "انشر", "اقفال" is not "اقفل".
fn arabic_stem(s: &str, stems: &[&str]) -> bool {
    s.split_whitespace().any(|w| {
        let w = w.strip_prefix(['و', 'ف']).filter(|r| stems.iter().any(|st| r.starts_with(st))).unwrap_or(w);
        stems.iter().any(|st| w.strip_prefix(st).is_some_and(|r| ["", "ه", "ها", "هم", "ي", "يه", "وه", "يها", "وا", "ني", "نا", "ك", "كم"].contains(&r)))
    })
}
/// Does this delete, send, buy or publish something?
pub fn risky(s: &str) -> bool {
    const RISKY: [&str; 34] = [
        "delete", "remove", "erase", "discard", "empty trash", "empty the trash", "empty bin", "empty recycle bin", "format disk", "format drive", "factory", "reset", "send", "pay", "buy", "purchase", "checkout", "check out",
        "place order", "place your order", "place the order", "order now", "transfer", "subscribe", "unsubscribe", "log out", "sign out", "logout", "shut down", "restart", "uninstall", "submit", "publish", "dont save",
    ];
    let s = plain_words(s);
    // Arabic, normalized as in plain_words: delete, wipe, send, pay, buy, publish,
    // close, switch off, restart, empty, and the phrases that mean the same
    // (log out, cancel a subscription, confirm the order, factory reset, don't save).
    const RISKY_AR: [&str; 21] = [
        "احذف", "حذف", "امسح", "شيل", "ابعت", "ارسل", "ارسال", "ادفع", "دفع", "اشتري", "اشتر", "انشر",
        "اقفل", "اغلق", "اطفي", "ريستارت", "اشترك", "تحويل", "فورمات", "افرغ", "فضي",
    ];
    const RISKY_AR_PHRASES: [&str; 22] = [
        "سجل خروج", "تسجيل خروج", "تسجيل الخروج", "اعد تشغيل", "اعاده تشغيل", "اعد التشغيل", "اعاده التشغيل",
        "ايقاف التشغيل", "ايقاف تشغيل", "الغاء الاشتراك", "الغي الاشتراك", "الغي التثبيت", "ازاله التطبيق",
        "تاكيد الطلب", "اطلب الان", "اكمل الشراء", "اتمام الشراء", "حول المبلغ", "حول الفلوس",
        "اعاده ضبط المصنع", "ضبط المصنع", "لا تحفظ",
    ];
    RISKY.iter().any(|r| s.contains(&format!(" {r} "))) || s == " post "
        || arabic_stem(&s, &RISKY_AR) || RISKY_AR_PHRASES.iter().any(|r| s.contains(&format!(" {r} ")))
}
/// Would this name or these keys end a program, a window or the person's session?
pub fn ends(s: &str) -> bool {
    let s = s.to_lowercase();
    if ["cmd+q", "ctrl+q", "cmd+w", "ctrl+w", "alt+f4", "cmd+shift+w", "ctrl+shift+w", "ctrl+f4"].contains(&s.as_str()) || ["quit", "exit", "close", "log off", "shutdown"].iter().any(|e| s.strip_prefix(e).is_some_and(|r| !r.starts_with(char::is_alphanumeric))) {
        return true;
    }
    // Arabic first word: اقفل/اغلق (close), اخرج/خروج (exit), انهي/انهاء (end/quit), log out, shut down.
    let p = plain_words(&s);
    ["اقفل", "اغلق", "اغلاق", "الاغلاق", "اخرج", "خروج", "الخروج", "انهي", "انهاء", "الانهاء"].iter().any(|st| {
        p.starts_with(&format!(" {st} ")) || ["ه", "ها", "ي", "وا"].iter().any(|r| p.starts_with(&format!(" {st}{r} ")))
    }) || ["سجل خروج", "تسجيل خروج", "تسجيل الخروج", "ايقاف التشغيل"].iter().any(|e| p.starts_with(&format!(" {e} ")))
}
/// Did the person speak about ending something?
pub fn wants_to_end(said: &str) -> bool {
    let s = plain_words(said);
    ["quit", "exit", "close", "leave", "shut", "get rid", "done with", "finished with", "get out", "kill", "log off", "end it", "end this", "end the program", "end the app"].iter().any(|w| s.contains(&format!(" {w} ")))
        || ["cmd q", "ctrl q", "cmd w", "ctrl w", "alt f4", "control w", "control q", "command w", "command q"].iter().any(|k| s.contains(k))
        || arabic_stem(&s, &["اقفل", "اغلق", "اخرج", "خروج", "انهي", "انهاء", "اطفي"])
        || ["سجل خروج", "تسجيل خروج", "تسجيل الخروج"].iter().any(|w| s.contains(&format!(" {w} ")))
}
pub fn yes(s: &str) -> bool {
    let s = plain_words(s);
    [" yes ", " yeah ", " yep ", " yup ", " sure ", " ok ", " okay ", " do it ", " go ahead ", " confirm ", " please do "].iter().any(|y| s.starts_with(y))
        // ايوه/ايوا/اه, نعم, ماشي, تمام, حاضر, اكيد, موافق, صح, يلا, اعملها, اوكي
        || [" ايوه ", " ايوا ", " اه ", " نعم ", " ماشي ", " تمام ", " حاضر ", " اكيد ", " موافق ", " صح ", " يلا ", " اعملها ", " اعمل كده ", " اوكي "].iter().any(|y| s.starts_with(y))
}
pub fn no(s: &str) -> bool {
    let s = plain_words(s);
    if s.starts_with(" لا شيء ") {
        return false; // "nothing", not a refusal
    }
    // لا/لأ, مش عايز/عاوز, وقف, الغاء/الغي, خلاص, بلاش, استنى, كفاية, متعملش, سيبه
    let first = s.split_whitespace().next().unwrap_or("");
    [" no ", " nope ", " stop ", " cancel ", " dont ", " never mind ", " nevermind "].iter().any(|n| s.starts_with(n))
        || [" لا ", " مش عايز ", " مش عاوز ", " الغاء ", " خلاص ", " بلاش ", " استني ", " كفايه ", " متعملش ", " ما تعملش ", " سيبه ", " سيبها "].iter().any(|n| s.starts_with(n))
        || arabic_stem(first, &["وقف", "الغي"])
}

// ---------- is it really there? ----------

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sure {
    Yes,
    /// Show the place and ask first.
    Maybe,
    /// It is most likely not on the screen at all.
    No,
}
/// The hints from the whole picture and from the close-up, and how far apart the two answers are (in parts of the screen).
/// Measured with train/sure_test.py on 100 screenshots. Of 73 right clicks, 70 go through and 3 are asked about.
/// Of 100 things that were not there, 74 end in "I can't find that", 20 are asked about and 6 are clicked. The limits come from these same pictures.
pub fn sure_of(first: Option<Hint>, close: Option<Hint>, apart: f64) -> Sure {
    let (Some(a), Some(b)) = (first, close) else { return Sure::Yes }; // a provider does not say how sure it is
    match 0.5 * a.numbers - a.other.max(1e-5).log10() - b.other.max(1e-5).log10() - 15.0 * apart.min(0.2) {
        s if s >= 1.8 => Sure::Yes,
        s if s >= 0.3 => Sure::Maybe,
        _ => Sure::No,
    }
}

// ---------- reflexes: commands that need no model at all ----------

/// What is written on a key, for the word people say: "seven" is 7 and "times" is \u{d7}.
fn on_the_key(word: &str) -> &'static [&'static str] {
    const KEYS: [(&str, &[&str]); 28] = [
        ("zero", &["0"]), ("one", &["1"]), ("two", &["2"]), ("three", &["3"]), ("four", &["4"]), ("five", &["5"]), ("six", &["6"]), ("seven", &["7"]), ("eight", &["8"]), ("nine", &["9"]),
        ("plus", &["+", "add"]), ("add", &["+", "plus"]), ("minus", &["\u{2212}", "-", "\u{2013}", "subtract"]), ("subtract", &["\u{2212}", "-", "\u{2013}", "minus"]), ("times", &["\u{d7}", "*", "x", "multiply"]), ("multiply", &["\u{d7}", "*", "x"]), ("multiplied by", &["\u{d7}", "*", "x", "multiply"]),
        ("divide", &["\u{f7}", "/"]), ("divided by", &["\u{f7}", "/", "divide"]), ("equals", &["="]), ("equal", &["="]), ("equal sign", &["="]), ("percent", &["%"]), ("point", &["."]), ("dot", &["."]), ("decimal point", &["."]), ("plus sign", &["+"]), ("minus sign", &["\u{2212}", "-", "\u{2013}"]),
    ];
    KEYS.iter().find(|k| k.0 == word).map_or(&[], |k| k.1)
}
/// The number of the only thing with this name ("save button", "Save", "Edit > Select All", "seven").
pub fn named(name: &str, rows: &[Row]) -> Option<usize> {
    let name = name.to_lowercase();
    let short = [" button", " key", " link", " tab", " icon", " field", " menu"].iter().find_map(|s| name.strip_suffix(s)).unwrap_or(&name);
    let keys = on_the_key(short);
    let called = |r: &Row| {
        let whole = r.name.to_lowercase();
        let n = if r.role == "menu" { whole.rsplit(" > ").next().unwrap_or("").trim_end_matches('.') } else { &whole };
        n == short || n == name || whole == name || keys.contains(&n)
    };
    let mut hits = rows.iter().enumerate().filter(|(_, r)| called(r));
    match (hits.next(), hits.next()) {
        (Some((i, r)), None) if r.same == 0 => Some(i + 1),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Reflex {
    Open(String),
    Do(Step),
    /// select everything and delete it
    Empty,
}
/// How many letters have to change to get from one word to the other.
fn apart(a: &[char], b: &[char]) -> usize {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.iter().enumerate() {
        let mut corner = std::mem::replace(&mut row[0], i + 1);
        for (j, y) in b.iter().enumerate() {
            let best = (corner + (x != y) as usize).min(row[j] + 1).min(row[j + 1] + 1);
            corner = std::mem::replace(&mut row[j + 1], best);
        }
    }
    row[b.len()]
}
/// The one app whose name was heard a little differently: "text edit" and "text at it" are TextEdit.
fn sounds_like<'a>(name: &str, all_apps: &'a [String]) -> Option<&'a String> {
    let letters = |s: &str| s.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect::<Vec<char>>();
    let said = letters(name);
    let mut near: Vec<(usize, &String)> = all_apps.iter().filter_map(|a| {
        let app = letters(a);
        let d = apart(&said, &app);
        // "the message" is hardly the app Messages
        let many = |x: &[char], y: &[char]| x.len() == y.len() + 1 && x.starts_with(y) && x.ends_with(&['s']);
        let close = d == 0 || (said.len() >= 5 && d <= app.len() / 4 && said.first() == app.first() && !many(&app, &said) && !many(&said, &app));
        (close && !said.is_empty()).then_some((d, a))
    }).collect();
    near.sort_by_key(|n| n.0);
    match near[..] {
        [(_, a)] => Some(a),
        [(d, a), (e, _), ..] if d < e => Some(a),
        _ => None,
    }
}
/// "take me to the very end", "go back to the top of the page"
fn to_the_end(t: &str) -> &'static str {
    const WAYS: [&str; 16] = ["go", "go back", "go up", "go down", "go all the way", "scroll", "scroll back", "scroll up", "scroll down", "scroll all the way", "jump", "jump back", "take me", "take me back", "bring me", "bring me back"];
    let Some((_, place)) = t.split_once(" to the ").filter(|(how, _)| WAYS.contains(how)) else { return "" };
    let (place, of) = place.split_once(" of ").unwrap_or((place, "the page"));
    if !["page", "document", "file", "list", "text"].iter().any(|w| of.strip_prefix("the ").or(of.strip_prefix("this ")) == Some(w)) {
        return "";
    }
    match place.strip_prefix("very ").unwrap_or(place) {
        "top" | "start" | "beginning" => "scroll top",
        "bottom" | "end" => "scroll bottom",
        _ => "",
    }
}
pub fn reflex(said: &str, rows: &[Row], all_apps: &[String]) -> Option<Reflex> {
    let t = said.to_lowercase().replace(", ", " ");
    let mut t = t.trim().trim_end_matches(['.', '!', ',']).trim();
    for p in ["and ", "then ", "also ", "hey ", "okay ", "ok ", "so ", "now ", "please ", "can you ", "could you "] {
        t = t.strip_prefix(p).unwrap_or(t).trim_start_matches([',', ' ']);
    }
    t = t.strip_suffix(" please").unwrap_or(t).trim_end_matches(',');
    if !t.starts_with("type ") && !t.starts_with("write ") {
        t = t.strip_suffix(" instead").unwrap_or(t).trim_end_matches(','); // "no wait, open notes instead"
    }
    let line = match t {
        "scroll down" => "scroll down 5",
        "scroll up" => "scroll up 5",
        "page down" => "key pagedown",
        "page up" => "key pageup",
        "press enter" | "hit enter" | "enter" => "key enter",
        "press escape" => "key escape",
        "press tab" => "key tab",
        "copy" | "copy it" | "copy this" | "copy that" => "key copy",
        "paste" | "paste it" | "paste that" => "key paste",
        "undo" | "undo it" | "undo this" | "undo that" => "key undo",
        "redo" => "key redo",
        "cut" | "cut it" | "cut this" | "cut that" => "key cut",
        "save" | "save it" | "save this" | "save the file" => "key save",
        "select all" | "select everything" | "select it all" => "key selectall",
        "new tab" | "open a new tab" => "key newtab",
        "close tab" | "close this tab" => "key closetab",
        "go back" => "key back",
        "go forward" => "key forward",
        "refresh" | "reload" => "key reload",
        _ => to_the_end(t),
    };
    if !line.is_empty() {
        return Some(Reflex::Do(parse_line(line)));
    }
    // The same reflexes in Arabic (MSA and Egyptian), matched normalized.
    let mut ar = normalize_arabic(t).replace('،', " ");
    ar = ar.split_whitespace().collect::<Vec<_>>().join(" ");
    ar = ar.trim_end_matches(['.', '!', ',', '؟']).trim().to_string();
    for p in ["لو سمحت ", "من فضلك ", "يلا "] {
        ar = ar.strip_prefix(p).unwrap_or(&ar).trim_start().to_string();
    }
    for p in [" لو سمحت", " من فضلك"] {
        ar = ar.strip_suffix(p).unwrap_or(&ar).trim_end().to_string();
    }
    let ar_line = match ar.as_str() {
        "افتح تبويب جديد" | "افتح تاب جديد" | "اعمل تبويب جديد" | "اعمل تاب جديد" | "تبويب جديد" | "تاب جديد" => "key newtab",
        "اقفل التبويب" | "اقفل التاب" | "اغلق التبويب" | "اقفل التبويب ده" | "اقفل التاب ده" => "key closetab",
        "ارجع" | "ارجع لورا" | "رجوع" => "key back",
        "روح لقدام" | "لقدام" => "key forward",
        "حدث الصفحه" | "ريفريش" | "اعمل ريفريش" | "حدثها" => "key reload",
        "انسخ" | "انسخها" | "انسخه" => "key copy",
        "الصق" | "الصقها" | "الصقه" => "key paste",
        "تراجع" => "key undo",
        "احفظ" | "احفظها" | "احفظ الملف" => "key save",
        "حدد الكل" | "حدد كل حاجه" => "key selectall",
        "انزل" | "انزل تحت" => "scroll down 5",
        "اطلع" | "اطلع فوق" => "scroll up 5",
        "انتر" | "دوس انتر" | "اضغط انتر" => "key enter",
        "قصها" | "اقصها" | "اقص" => "key cut",
        _ => "",
    };
    if !ar_line.is_empty() {
        return Some(Reflex::Do(parse_line(ar_line)));
    }
    if ["امسح كل حاجه", "احذف كل حاجه", "امسح الكل", "احذف الكل", "امسح كل شيء", "احذف كل شيء"].contains(&ar.as_str()) {
        return Some(Reflex::Empty);
    }
    // "افتح الحاسبة" / "شغل سبوتيفاي": an app named in Arabic, if it is installed.
    if let Some(name) = ["افتح ", "شغل "].iter().find_map(|v| ar.strip_prefix(v)) {
        let name = name.strip_suffix(" ابلكيشن").or(name.strip_suffix(" تطبيق")).unwrap_or(name);
        let apps: &[&str] = match name {
            "الحاسبه" | "حاسبه" => &["Calculator"],
            "الملاحظات" | "ملاحظات" => &["Notes"],
            "الاعدادات" | "اعدادات" => &["Settings", "System Settings"],
            "الصور" => &["Photos"],
            "الرسايل" | "رسايل" => &["Messages"],
            "التقويم" => &["Calendar"],
            "البريد" | "الايميل" => &["Mail"],
            "الملفات" => &["Files", "Finder"],
            "الموسيقي" => &["Music"],
            "الخرايط" => &["Maps"],
            "الساعه" => &["Clock"],
            "الطقس" => &["Weather"],
            "الكاميرا" => &["Camera"],
            "المتصفح" | "كروم" => &["Google Chrome", "Chromium", "Firefox", "Safari"],
            "فايرفوكس" => &["Firefox"],
            "سفاري" => &["Safari"],
            "سبوتيفاي" => &["Spotify"],
            "واتساب" => &["WhatsApp"],
            "تيليجرام" | "تلجرام" => &["Telegram"],
            "يوتيوب" => &["YouTube"],
            "فيسبوك" => &["Facebook"],
            "انستجرام" | "انستغرام" => &["Instagram"],
            "ديسكورد" => &["Discord"],
            "زوم" => &["Zoom"],
            "وورد" | "ورد" => &["Microsoft Word"],
            "اكسل" => &["Microsoft Excel"],
            _ => &[],
        };
        if let Some(a) = apps.iter().find_map(|c| all_apps.iter().find(|a| a.eq_ignore_ascii_case(c))) {
            if !rows.iter().any(|r| r.role != "app" && r.name.eq_ignore_ascii_case(a)) {
                return Some(Reflex::Open(a.clone()));
            }
        }
    }
    if ["what do you see", "what can you see", "what is on the screen", "what's on the screen", "what is on my screen", "what's on my screen", "what am i looking at", "describe the screen", "describe my screen"].contains(&t.trim_end_matches('?').strip_suffix(" here").unwrap_or(t.trim_end_matches('?'))) {
        return Some(Reflex::Do(Step::Tell));
    }
    if let Some(what) = ["delete ", "erase ", "clear ", "remove "].iter().find_map(|v| t.strip_prefix(v)) {
        if ["everything", "all of it", "it all", "all the text", "all text", "the whole text", "everything in here"].contains(&what) {
            return Some(Reflex::Empty);
        }
    }
    for verb in ["open up ", "open ", "launch ", "start ", "switch to "] {
        let Some(name) = t.strip_prefix(verb) else { continue };
        let name = name.strip_prefix("the ").unwrap_or(name);
        let name = name.strip_suffix(" app").unwrap_or(name);
        let mut hits = all_apps.iter().filter(|a| a.to_lowercase() == name);
        if let (Some(a), None) = (hits.next(), hits.next()) {
            if !rows.iter().any(|r| r.role != "app" && r.name.to_lowercase() == name) {
                return Some(Reflex::Open(a.clone()));
            }
        } else if let Some(a) = sounds_like(name, all_apps).filter(|_| !rows.iter().any(|r| r.role != "app" && r.name.to_lowercase().contains(name))) {
            return Some(Reflex::Open(a.clone()));
        }
        break;
    }
    for (verb, how) in [
        ("double click ", How::Double), ("right click ", How::Right), ("show me ", How::Show), ("where is ", How::Show), ("highlight ", How::Show), ("click ", How::Click), ("press ", How::Click), ("tap ", How::Click), ("hit ", How::Click), ("select ", How::Click),
    ] {
        let Some(name) = t.strip_prefix(verb) else { continue };
        let name = name.strip_prefix("on ").unwrap_or(name);
        let name = name.strip_prefix("the ").unwrap_or(name);
        if let (How::Show, Some(title)) = (how, name.strip_suffix(" menu")) {
            // the title of a whole menu: any of its items tells where it is
            if let Some(i) = rows.iter().position(|r| r.role == "menu" && r.name.split(" > ").next().is_some_and(|t| t.to_lowercase() == title)) {
                return Some(Reflex::Do(Step::Click(how, To::Row(i + 1))));
            }
        }
        if let Some(n) = named(name, rows) {
            return Some(Reflex::Do(Step::Click(how, To::Row(n))));
        }
        break;
    }
    None
}

/// A browser task done with the keyboard alone: a new tab, the address bar,
/// the words, enter. No looking at the picture, so it cannot fail to find
/// the search box. Only when a browser is in front (or the person named one
/// and it is in front); anything else is left to the model.
/// Sites people name in Arabic (normalized), as the address bar wants them.
fn arabic_site(name: &str) -> &'static str {
    match name.strip_prefix("ال").unwrap_or(name) {
        "يوتيوب" | "youtube" => "youtube.com",
        "واتساب" | "واتس اب" | "whatsapp" => "web.whatsapp.com",
        "جوجل" | "google" => "google.com",
        "جيت هب" | "جيثب" | "github" => "github.com",
        "فيسبوك" | "facebook" => "facebook.com",
        "انستجرام" | "انستغرام" | "instagram" => "instagram.com",
        "تيليجرام" | "تلجرام" | "telegram" => "web.telegram.org",
        "ويكيبيديا" | "wikipedia" => "wikipedia.org",
        "جيميل" | "gmail" => "mail.google.com",
        "ريديت" | "reddit" => "reddit.com",
        "نتفليكس" | "netflix" => "netflix.com",
        "سبوتيفاي" | "spotify" => "open.spotify.com",
        "تويتر" | "twitter" => "twitter.com",
        "امازون" | "amazon" => "amazon.com",
        "لينكدان" | "linkedin" => "linkedin.com",
        "تيك توك" | "tiktok" => "tiktok.com",
        "شات جي بي تي" | "chatgpt" => "chatgpt.com",
        "كلود" | "claude" => "claude.ai",
        _ => "",
    }
}
/// The words as said, and the same words normalized for matching.
fn arabic_tokens(said: &str) -> (Vec<String>, Vec<String>) {
    let orig: Vec<String> = said.split_whitespace().map(|t| t.trim_matches(|c: char| !c.is_alphanumeric() && c != '.').trim_end_matches('.').to_string()).filter(|t| !t.is_empty()).collect();
    let norm = orig.iter().map(|t| normalize_arabic(&t.to_lowercase())).collect();
    (orig, norm)
}
/// What an Arabic "افتح/روح ل/ابحث عن/دور على ..." asks the address bar for,
/// and what is left to do after it ("روح لواتساب وابعت لمسعود ...").
fn arabic_query(said: &str) -> Option<(String, Option<String>)> {
    let (orig, norm) = arabic_tokens(said);
    let verb = |t: &str, stem: &str| t.strip_prefix(stem).is_some_and(|r| ["", "ي", "وا"].contains(&r));
    for i in 0..norm.len() {
        let w = norm[i].strip_prefix('و').filter(|r| ["ابحث", "دور", "افتح", "روح", "اذهب", "ادخل", "شغل", "فتش"].iter().any(|v| verb(r, v))).unwrap_or(&norm[i]);
        let (kind, mut j) = if verb(w, "ابحث") || verb(w, "فتش") {
            ("search", i + 1 + usize::from(norm.get(i + 1).is_some_and(|t| t == "عن")))
        } else if verb(w, "دور") && norm.get(i + 1).is_some_and(|t| t == "علي" || t == "عن") {
            ("search", i + 2)
        } else if verb(w, "افتح") || verb(w, "شغل") {
            ("open", i + 1 + usize::from(norm.get(i + 1).is_some_and(|t| t == "لي")))
        } else if verb(w, "روح") || verb(w, "اذهب") || verb(w, "ادخل") {
            let mut j = i + 1 + usize::from(norm.get(i + 1).is_some_and(|t| t == "بينا"));
            if norm.get(j).is_some_and(|t| ["الي", "علي", "ل"].contains(&t.as_str())) {
                j += 1;
            }
            ("open", j)
        } else {
            continue;
        };
        if kind == "search" && norm.get(j).is_some_and(|t| t == "في") && norm.get(j + 1).is_some_and(|t| !arabic_site(t).is_empty()) && norm.get(j + 2).is_some_and(|t| t == "عن") {
            j += 3; // "ابحث في جوجل عن ..."
        }
        // where the ask ends: "... وابعت لمسعود ..." is the next step, "... وكبر الشاشة" is a key
        let (mut end, mut next) = (norm.len(), None);
        for k in j + 1..norm.len() {
            let t = &norm[k];
            if ["وابعت", "وارسل", "وقول", "وكلم"].iter().any(|v| verb(t, v)) {
                end = k;
                let mut rest = orig[k..].to_vec();
                rest[0] = rest[0].strip_prefix('و').unwrap_or(&rest[0]).to_string();
                next = Some(rest.join(" "));
                break;
            }
            if ["كبر", "وكبر", "ملء", "وملء"].contains(&t.as_str()) {
                end = k;
                break;
            }
        }
        let (mut qn, mut qo) = (norm[j..end].to_vec(), orig[j..end].to_vec());
        // "روح ليوتيوب": the ل of "to" stuck to the name
        if kind == "open" {
            let stripped = qn.first().and_then(|f| f.strip_prefix('ل')).filter(|r| !arabic_site(r).is_empty() || r.contains('.')).map(str::to_string);
            if let Some(r) = stripped {
                qn[0] = r.clone();
                qo[0] = r;
            }
        }
        loop {
            let n = qn.len();
            if n >= 3 && qn[n - 3] == "في" && (qn[n - 2] == "تبويب" || qn[n - 2] == "تاب") && qn[n - 1] == "جديد" {
                qn.truncate(n - 3);
                qo.truncate(n - 3);
            } else if n >= 2 && ((qn[n - 2] == "في" && (qn[n - 1] == "المتصفح" || qn[n - 1] == "كروم")) || (qn[n - 2] == "لو" && qn[n - 1] == "سمحت") || (qn[n - 2] == "من" && qn[n - 1] == "فضلك")) {
                qn.truncate(n - 2);
                qo.truncate(n - 2);
            } else {
                break;
            }
        }
        let site_word = qn.first().is_some_and(|t| t == "موقع" || t == "الموقع");
        if site_word {
            qn.remove(0);
            qo.remove(0);
        }
        if qn.is_empty() || qn == ["تبويب", "جديد"] || qn == ["تاب", "جديد"] {
            continue;
        }
        let known = arabic_site(&qn.join(" "));
        if !known.is_empty() {
            return Some((known.to_string(), next));
        }
        if kind == "search" {
            return Some((qo.join(" "), next));
        }
        if qn.len() == 1 && qn[0].contains('.') {
            return Some((qo[0].clone(), next));
        }
        if site_word && qn.len() == 1 {
            // "افتح موقع example" is example.com; an Arabic name is typed as-is
            // and the address bar searches for it.
            return Some((if qn[0].is_ascii() { format!("{}.com", qo[0]) } else { qo[0].clone() }, next));
        }
        // "افتح الحاسبة" is an app, not a page: leave it to the reflexes and the
        // model, but a later "وابحث عن ..." in the same breath still counts.
    }
    None
}
/// The tab named in "go to the existing YouTube tab", if any.
pub fn tab_target(said: &str) -> Option<String> {
    // "روح لتبويب يوتيوب" / "افتح التاب بتاع واتساب": the tab named in Arabic.
    let (_, norm) = arabic_tokens(said);
    for i in 0..norm.len() {
        let t = norm[i].trim_start_matches("لل").trim_start_matches('ل').trim_start_matches("ال");
        if t != "تبويب" && t != "تاب" {
            continue;
        }
        let j = i + 1 + usize::from(norm.get(i + 1).is_some_and(|t| t == "بتاع" || t == "بتاعت"));
        let Some(name) = norm.get(j) else { continue };
        if ["جديد", "اللي", "التالي", "السابق", "ده", "دي"].contains(&name.as_str()) {
            return None;
        }
        let site = arabic_site(name);
        if site == "mail.google.com" {
            return Some("gmail".into());
        }
        if !site.is_empty() {
            // web.whatsapp.com -> whatsapp, youtube.com -> youtube: how the tab title reads
            return Some(site.split('.').find(|l| !["web", "www", "open"].contains(l)).unwrap_or(site).to_string());
        }
        return name.is_ascii().then(|| name.clone());
    }
    let low = said.to_lowercase();
    if !low.contains(" tab") || (low.contains("new") && low.contains("tab") && !low.contains("existing")) {
        return None;
    }
    ["go to the ", "go to ", "switch to the ", "switch to ", "open the existing ", "open the ", "find the "]
        .iter()
        .find_map(|v| low.find(v).map(|i| &low[i + v.len()..]))
        .and_then(|r| r.split(" tab").next())
        .map(|t| t.trim().trim_start_matches("existing ").trim_start_matches("active ").trim_start_matches("open ").trim().to_string())
        .filter(|t| !t.is_empty() && t.len() < 40 && !["next", "previous", "prev", "last", "first", "second", "third"].contains(&t.as_str()))
}
pub fn browser_steps(said: &str, app: &str, rows: &[Row]) -> Option<Vec<Step>> {
    let app = app.to_lowercase();
    if !["chrome", "chromium", "firefox", "brave", "edge", "arc", "safari", "opera", "vivaldi"].iter().any(|b| app.contains(b)) {
        return None;
    }
    let lower = said.to_lowercase();
    if lower.len() != said.len() {
        return None;
    }
    let mut t = lower.trim().trim_end_matches(['.', '!', '?']).trim();
    for p in ["and ", "then ", "also ", "hey ", "okay ", "ok ", "so ", "now ", "please ", "can you ", "could you "] {
        t = t.strip_prefix(p).unwrap_or(t).trim_start_matches([',', ' ']);
    }
    let rest = said.trim().trim_end_matches(['.', '!', '?']).trim();
    let low = t;
    // Arabic, normalized and padded: "افتح تبويب/تاب جديد" is a new tab too.
    let arp = plain_words(said);
    let ar_new_tab = ((arp.contains(" تبويب جديد ") || arp.contains(" تاب جديد ")) && arabic_stem(&arp, &["افتح", "اعمل", "انشي", "هات"])) || arp == " تبويب جديد " || arp == " تاب جديد ";
    let new_tab = (low.contains("new") && low.contains("tab") && ["open", "create", "make", "start"].iter().any(|v| low.starts_with(v) || low.contains(&format!(" {v} ")))) || ar_new_tab;
    // what to search for or open, if the person said it in the same breath:
    // "open new chrome tab and open example site", "search for x and open the site"
    let query = |s: &str| -> Option<String> {
        let l = s.to_lowercase();
        for v in ["search for ", "search ", "google ", "look up ", "go to ", "visit ", "open "] {
            let mut from = 0;
            while let Some(i) = l[from..].find(v).map(|i| i + from) {
                from = i + v.len();
                let mut q = s[i + v.len()..].trim();
                let mut site = false;
                for end in [" and open the site", " and open it", " and go to it", " and open that", " in a new tab", " in chrome", " in the browser", " please", " site", " website"] {
                    if q.to_lowercase().ends_with(end) {
                        site |= end.contains("site");
                        q = q[..q.len() - end.len()].trim();
                    }
                }
                let q = q.trim_end_matches(['.', '!', '?', ',']).trim();
                // "open the site" alone names nothing; "open spotify" is an app, not a page
                if q.is_empty() || q.contains("tab") || ["the site", "it", "that", "the page"].contains(&q.to_lowercase().as_str()) {
                    continue;
                }
                if v == "open " && !site && !q.contains('.') {
                    continue;
                }
                // "open example site" and "search for example and open the site" mean the site itself
                if site && !q.contains('.') && !q.contains(' ') {
                    return Some(format!("{q}.com"));
                }
                // "go to whatsapp and send mesut ..." goes to WhatsApp; the rest is the next step
                let q = if v.starts_with("search") || v.starts_with("google") || v.starts_with("look") { q } else { q.split(" and ").next().unwrap_or(q).trim() };
                let known = match q.to_lowercase().as_str() {
                    "whatsapp" => "web.whatsapp.com",
                    "youtube" => "youtube.com",
                    "github" => "github.com",
                    "wikipedia" => "wikipedia.org",
                    "gmail" => "mail.google.com",
                    "telegram" => "web.telegram.org",
                    "messenger" => "messenger.com",
                    "instagram" => "instagram.com",
                    "facebook" => "facebook.com",
                    "reddit" => "reddit.com",
                    "netflix" => "netflix.com",
                    "spotify" => "open.spotify.com",
                    _ => "",
                };
                if !known.is_empty() {
                    return Some(known.to_string());
                }
                if !v.starts_with("search") && q.split_whitespace().count() > 4 {
                    continue;
                }
                return Some(q.to_string());
            }
        }
        None
    };
    let mut steps = vec![];
    // an already-open tab by name: "go to the existing YouTube tab"
    if !new_tab {
        let target = tab_target(said);
        if let Some(t) = target {
            if let Some(i) = rows.iter().position(|r| r.role == "tab" && r.name.to_lowercase().contains(&t)) {
                steps.push(Step::Click(How::Click, To::Row(i + 1)));
            }
        }
    }
    // "بدل/غير التبويب", "التبويب اللي بعده/التالي" and the one before it.
    let phrase = |w: &str| arp.contains(&format!(" {w} ")) || arp.contains(&format!(" و{w} "));
    let ar_next = ["بدل التبويب", "بدل التاب", "غير التبويب", "غير التاب", "التبويب اللي بعده", "التاب اللي بعده", "التبويب التالي", "التاب التالي"].iter().any(|w| phrase(w));
    let ar_prev = ["التبويب اللي قبله", "التاب اللي قبله", "التبويب السابق", "التاب السابق"].iter().any(|w| phrase(w));
    if steps.is_empty() && (low.contains("next tab") || low.contains("switch tab") || low.contains("change tab") || ar_next) {
        steps.push(Step::Key("nexttab".into(), 1));
    }
    if steps.is_empty() && (low.contains("previous tab") || low.contains("prev tab") || low.contains("last tab") || ar_prev) {
        steps.push(Step::Key("prevtab".into(), 1));
    }
    if steps.is_empty() {
        for (word, n) in [("first", 1), ("second", 2), ("third", 3), ("fourth", 4), ("fifth", 5), ("sixth", 6), ("seventh", 7), ("eighth", 8), ("ninth", 9)] {
            if low.contains(&format!("{word} tab")) || low.contains(&format!("tab {n}")) {
                steps.push(Step::Key(format!("tab{n}"), 1));
                break;
            }
        }
    }
    if new_tab {
        steps.push(Step::Key("newtab".into(), 1));
    }
    // a video fullscreen is one key, once the right tab is in front:
    // "كبر الشاشة", "ملء الشاشة", "الشاشة الكاملة", and "صغر الشاشة" on the way out
    let ar_full = arp.contains("ملء الشاشه") || arp.contains(" الشاشه الكامله ") || (arabic_stem(&arp, &["كبر", "صغر"]) && (arp.contains(" الشاشه ") || arp.contains(" الفيديو ")));
    let fullscreen = low.contains("fullscreen") || low.contains("full screen") || ar_full;
    let (ar_query, ar_next_step) = match arabic_query(rest) {
        Some((q, n)) => (Some(q), n),
        None => (None, None),
    };
    match query(rest).or(ar_query) {
        Some(q) if steps.is_empty() || new_tab => {
            // a bare name with no dot is a search; the address bar does both
            steps.push(Step::Key("address".into(), 1));
            steps.push(Step::Type(q));
            steps.push(Step::Key("enter".into(), 1));
            // "... and send mesut a short story about a cat" is the next step, once the page is there
            if let Some(n) = ar_next_step {
                steps.push(Step::Next(n));
            } else {
                let l = rest.to_lowercase();
                for v in [" and send ", " and tell ", " and message ", " and write "] {
                    if let Some(i) = l.find(v) {
                        steps.push(Step::Next(rest[i + 5..].trim().to_string()));
                        break;
                    }
                }
            }
            Some(steps)
        }
        _ if fullscreen => {
            // "اخرج من ملء الشاشة" / "الغي ملء الشاشة" / "صغر الشاشة" leaves it
            let out = ["exit", "leave", "close", "stop"].iter().any(|v| low.contains(v)) || (ar_full && arabic_stem(&arp, &["اخرج", "الغي", "صغر"]));
            steps.push(Step::Key(if out { "escape".into() } else { "f".into() }, 1));
            Some(steps)
        }
        _ if !steps.is_empty() => Some(steps),
        _ => None,
    }
}

// ---------- writing: leaves out blanks such as [Your Name] ----------

/// Text comes in small pieces. A blank like "[Your Name]" is dropped; "[ ]" and "[x]" stay.
#[derive(Default)]
pub struct Blanks {
    held: String,
    begun: bool,
}
impl Blanks {
    pub fn piece(&mut self, t: &str) -> String {
        let mut out = String::new();
        for c in t.chars() {
            if !self.begun && c.is_whitespace() {
                continue;
            }
            self.begun = true;
            if self.held.is_empty() {
                if c == '[' { self.held.push(c) } else { out.push(c) }
                continue;
            }
            self.held.push(c);
            if c == ']' {
                let held = std::mem::take(&mut self.held);
                let inside = &held[1..held.len() - 1];
                if !(inside.chars().filter(|c| c.is_alphabetic()).count() > 2 && inside.chars().all(|c| c.is_alphanumeric() || " '/-_".contains(c))) {
                    out += &held;
                }
            } else if c == '\n' || self.held.chars().count() > 40 {
                out += &std::mem::take(&mut self.held);
            }
        }
        out
    }
    pub fn rest(&mut self) -> String {
        std::mem::take(&mut self.held)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: u64, role: &'static str, name: &str, value: &str) -> Item {
        Item { id, role, name: name.into(), value: value.into() }
    }
    fn screen() -> Screen {
        Screen {
            app: "Notes".into(),
            items: vec![item(1, "button", "New Note", ""), item(2, "slider", "Volume", "49"), item(3, "checkbox", "Subtitles", "off"), item(4, "link", "More", ""), item(5, "link", "More", ""), item(6, "button", "  ", ""), item(7, "text", "Hello", "unused")],
            menus: vec!["File > New Note".into(), "Format > Bold".into()],
            apps: vec!["Notes".into(), "Spotify".into()],
            all_apps: vec!["Notes".into(), "Spotify".into(), "Calendar".into()],
            size: (1440.0, 900.0),
            scale: 2.0,
            ..Default::default()
        }
    }

    #[test]
    fn list_is_written_as_in_training() {
        let l = make_list(&screen());
        assert_eq!(l.text, "001 menu File > New Note\n002 menu Format > Bold\n003 button New Note\n004 slider Volume 49\n005 checkbox Subtitles off\n006 link More\n007 text Hello\n008 app Notes\n009 app Spotify");
        assert_eq!(l.rows[5].same, 1);
        let s = Screen { sheet: Some("sheet Budget | selected F2".into()), ..screen() };
        assert!(make_list(&s).text.starts_with("sheet Budget | selected F2\n001 menu"));
        assert!(list_prompt("001 button <b>").ends_with("On screen:\n001 button (b>\n\nThe person said:"));
        assert_eq!(tidy("  Save\u{2026}  now "), "Save... now");
    }
    #[test]
    fn answers() {
        use Step::*;
        let a = parse("click 003\nclick 250 999\nshow 012\ndrag 001 002\ndrag 100 100 200 200\nscroll down\nscroll up 99\nscroll top\ntype Hello there\nkey ctrl+C\nkey down 5\nset 005 on\ncell b5\ncell 1:1\nwindow left\nnext open the file\nwrite\nwait\nclick 12\ncell hello5x\ndance");
        assert_eq!(a[0], Click(How::Click, To::Row(3)));
        assert_eq!(a[1], Click(How::Click, To::Point(0.2505, 0.9995)));
        assert_eq!(a[2], Click(How::Show, To::Row(12)));
        assert_eq!(a[3], Drag(To::Row(1), To::Row(2)));
        assert!(matches!(a[4], Drag(To::Point(..), To::Point(..))));
        assert_eq!(a[5..8], [Scroll("down".into(), 5), Scroll("up".into(), 60), Scroll("top".into(), 0)]);
        assert_eq!(a[8], Type("Hello there".into()));
        assert_eq!(a[9..11], [Key("ctrl+c".into(), 1), Key("down".into(), 5)]);
        assert_eq!(a[11], Set(5, "on".into()));
        assert_eq!(a[12..14], [Cell("B5".into()), Cell("1:1".into())]);
        assert_eq!(a[14..18], [Window("left".into()), Next("open the file".into()), Write, Wait]);
        assert!(a[18..].iter().all(|s| matches!(s, Unknown(_))));
    }
    #[test]
    fn picture_sizes() {
        for (w, h) in [(2880.0, 1800.0), (1920.0, 1080.0), (1080.0, 2400.0), (3440.0, 1440.0), (800.0, 600.0)] {
            let (a, b) = fit(w, h, LOOK, 1.0);
            assert!(a % 32 == 0 && b % 32 == 0 && a * b <= LOOK * 1024 && a * b >= 64 * 1024, "{w}x{h} -> {a}x{b}");
        }
        assert_eq!(fit(320.0, 320.0, CLOSE, CLOSE_GROW), (448, 448));
    }
    #[test]
    fn keys() {
        assert_eq!(shortcut("copy", Platform::Mac), "cmd+c");
        assert_eq!(shortcut("copy", Platform::Windows), "ctrl+c");
        assert_eq!(shortcut("ctrl+return", Platform::Linux), "ctrl+enter");
        assert_eq!(shortcut("cmd+k", Platform::Windows), "ctrl+k");
        assert_eq!(shortcut("ctrl+c", Platform::Mac), "ctrl+c");
        assert_eq!(cell_keys("Microsoft Excel", Platform::Mac), "ctrl+g");
    }
    #[test]
    fn asks_first() {
        for s in ["Delete", "Send message", "Don\u{2019}t Save", "Place your order", "Sign Out", "Empty Trash"] {
            assert!(risky(s), "{s}");
        }
        for s in ["Format", "Post office", "Sender", "Save", "Deleted items", "Paypal"] {
            assert!(!risky(s), "{s}");
        }
        assert!(yes("Yes, please") && yes("ok") && !yes("yesterday") && no("No!") && !no("nothing"));
    }
    #[test]
    fn names_of_apps_heard_a_little_differently() {
        let apps: Vec<String> = ["TextEdit", "Calculator", "Calendar", "Chess", "Messages", "Photos", "Photo Booth", "FindMy", "Notes", "Mail", "Dictionary", "Grapher", "QuickTime Player"].map(String::from).to_vec();
        let o = |s: &str| match reflex(s, &[], &apps) {
            Some(Reflex::Open(a)) => a,
            _ => String::new(),
        };
        for (said, app) in [("open text at it", "TextEdit"), ("Open text edit.", "TextEdit"), ("open the calculater", "Calculator"), ("open the calculus", ""), ("open find my", "FindMy"), ("open quick time player", "QuickTime Player"), ("open the photo booth", "Photo Booth"),
            ("open the message", ""), ("open the photo", ""), ("open photoshop", ""), ("open the male", ""), ("open the first mail", ""), ("open the graphic", ""), ("open the door", ""), ("open the note", "")] {
            assert_eq!(o(said), app, "{said}");
        }
    }
    #[test]
    fn reflexes() {
        let l = make_list(&screen());
        let r = |s: &str| reflex(s, &l.rows, &screen().all_apps);
        assert_eq!(r("Hey, open Spotify"), Some(Reflex::Open("Spotify".into())));
        assert_eq!(r("open the calendar app"), Some(Reflex::Open("Calendar".into())));
        assert_eq!(r("open the calendar instead."), Some(Reflex::Open("Calendar".into())));
        assert_eq!(r("scroll down please"), Some(Reflex::Do(Step::Scroll("down".into(), 5))));
        assert_eq!(r("turn the subtitles on"), None);
        assert_eq!(r("click on the subtitles"), Some(Reflex::Do(Step::Click(How::Click, To::Row(5)))));
        assert_eq!(r("click bold"), Some(Reflex::Do(Step::Click(How::Click, To::Row(2)))));
        assert_eq!(r("click new note"), None, "the menu and the button have the same name: the model decides");
        assert_eq!(r("click more"), None, "two links have this name");
        assert_eq!(r("where is the format menu"), Some(Reflex::Do(Step::Click(How::Show, To::Row(2)))));
        assert_eq!(r("open spotify and play kind of blue"), None);
        for end in ["take me to the very end", "go to the end of the document", "scroll down to the bottom", "Go to the bottom."] {
            assert_eq!(r(end), Some(Reflex::Do(Step::Scroll("bottom".into(), 0))), "{end}");
        }
        assert_eq!(r("go back to the top of this page"), Some(Reflex::Do(Step::Scroll("top".into(), 0))));
        assert!(r("go to the end of the week").is_none() && r("go to the top of the third paragraph").is_none());
        let keys: Vec<Row> = ["7", "\u{d7}", "=", "\u{2212}"].iter().map(|n| Row { role: "button", name: n.to_string(), ..Default::default() }).collect();
        for (n, key) in ["press the seven button", "press times", "press equals", "press minus"].iter().enumerate() {
            assert_eq!(reflex(key, &keys, &[]), Some(Reflex::Do(Step::Click(How::Click, To::Row(n + 1)))), "{key}");
        }
        let words: Vec<Row> = ["Multiply", "Subtract", "Add", "Divide"].iter().map(|n| Row { role: "button", name: n.to_string(), ..Default::default() }).collect();
        for (n, key) in ["press times", "press minus", "press plus", "press divided by"].iter().enumerate() {
            assert_eq!(reflex(key, &words, &[]), Some(Reflex::Do(Step::Click(How::Click, To::Row(n + 1)))), "{key}");
        }
        assert_eq!(named("File > New Note", &l.rows), Some(1));
        assert!(r("What do you see?") == Some(Reflex::Do(Step::Tell)) && r("what do you see here") == Some(Reflex::Do(Step::Tell)) && r("what do you see in the first row").is_none());
        let b = |s: &str| browser_steps(s, "Google Chrome", &[]);
        assert_eq!(b("open new chrome browser tab"), Some(vec![Step::Key("newtab".into(), 1)]));
        assert_eq!(b("search for example.com and open the site"), Some(vec![Step::Key("address".into(), 1), Step::Type("example.com".into()), Step::Key("enter".into(), 1)]));
        assert_eq!(b("open a new tab and search for wikipedia"), Some(vec![Step::Key("newtab".into(), 1), Step::Key("address".into(), 1), Step::Type("wikipedia.org".into()), Step::Key("enter".into(), 1)]));
        assert_eq!(b("open example.com"), Some(vec![Step::Key("address".into(), 1), Step::Type("example.com".into()), Step::Key("enter".into(), 1)]));
        assert_eq!(browser_steps("search for example.com", "Calculator", &[]), None);
        assert_eq!(b("open the calculator"), None);
        assert_eq!(b("open new chrome tab and open example site"), Some(vec![Step::Key("newtab".into(), 1), Step::Key("address".into(), 1), Step::Type("example.com".into()), Step::Key("enter".into(), 1)]));
        assert_eq!(b("search for example and open the site"), Some(vec![Step::Key("address".into(), 1), Step::Type("example.com".into()), Step::Key("enter".into(), 1)]));
        assert_eq!(b("switch tabs"), Some(vec![Step::Key("nexttab".into(), 1)]));
        assert_eq!(b("go to the third tab"), Some(vec![Step::Key("tab3".into(), 1)]));
        assert_eq!(b("fullscreen the video"), Some(vec![Step::Key("f".into(), 1)]));
        assert_eq!(b("exit fullscreen"), Some(vec![Step::Key("escape".into(), 1)]));
        assert_eq!(b("go to whatsapp and send mesut a short story about a cat"),
            Some(vec![Step::Key("address".into(), 1), Step::Type("web.whatsapp.com".into()), Step::Key("enter".into(), 1), Step::Next("send mesut a short story about a cat".into())]));
        let tabs = vec![Row { role: "tab", name: "YouTube".into(), ..Default::default() }];
        assert_eq!(browser_steps("go to the existing YouTube tab and fullscreen the video that exists", "Google Chrome", &tabs),
            Some(vec![Step::Click(How::Click, To::Row(1)), Step::Key("f".into(), 1)]));
        assert!(r("Delete everything.") == Some(Reflex::Empty) && r("delete everything after the title").is_none());
    }
    #[test]
    fn closing() {
        assert!(ends("Quit") && ends("Close Tab") && ends("ctrl+q") && ends("close"));
        assert!(!ends("Closed captions") && !ends("Save") && !ends("ctrl+s"));
        assert!(wants_to_end("please close this") && wants_to_end("press ctrl+w") && !wants_to_end("take me to the very end"));
    }
    #[test]
    fn menus_that_are_meant() {
        let s = Screen { menus: (0..30).map(|i| format!("Edit > Thing {i}")).chain(["View > Line Numbers".into()]).collect(), ..Default::default() };
        assert!(!make_list(&s).text.contains("Line Numbers"));
        let l = make_list_for(&s, "Turn on the line numbers, please");
        assert_eq!((l.rows.len(), l.rows[15].name.as_str()), (16, "View > Line Numbers"));
        assert_eq!(make_list_for(&s, "scroll down").text, make_list(&s).text, "nothing has to be read again");
    }
    #[test]
    fn long_requests() {
        let s = |t: &str| steps_in(t);
        assert_eq!(s("Open the calculator, then press 7, then press times and then press 8, and finally press equals"), ["Open the calculator", "press 7", "press times", "press 8", "press equals"]);
        assert_eq!(s("open notes, press 1, press 2; scroll down"), ["open notes", "press 1", "press 2", "scroll down"]);
        assert_eq!(s("Go to the end. Then type Buy milk, eggs and bread, then save it."), ["Go to the end", "type Buy milk, eggs and bread", "save it."]);
        assert_eq!(s("write an email to Sam, tell him that I am late"), ["write an email to Sam, tell him that I am late"], "that is one email");
        assert_eq!(s("make a list with milk, then eggs"), ["make a list with milk, then eggs"], "eggs are not an action");
        assert_eq!(s("open spotify and play kind of blue"), ["open spotify and play kind of blue"], "the model knows this one");
        assert_eq!(s("scroll down"), ["scroll down"]);
        assert_eq!(s(" \u{645}\u{631}\u{62d}\u{628}\u{627}, then open notes"), ["\u{645}\u{631}\u{62d}\u{628}\u{627}", "open notes"]);
        assert_eq!(s(""), Vec::<String>::new());
    }
    #[test]
    fn arabic_safety_words() {
        // normalization: diacritics, tatweel, digits, hamza/ة/ى forms
        assert_eq!(normalize_arabic("اِحْذِف"), "احذف");
        assert_eq!(normalize_arabic("احــذف ١٢٣"), "احذف 123");
        assert_eq!(normalize_arabic("إرسال الشاشة على"), "ارسال الشاشه علي");
        for s in ["احذف الملف", "احذفها", "واحذف ده", "امسح الكل", "ابعت الرسالة", "ابعتيه لمسعود", "ارسل الإيميل", "إرسال", "ادفع دلوقتي", "اشتري ده", "انشر البوست", "سجل خروج", "تسجيل الخروج", "اقفل الجهاز", "اطفي الكمبيوتر", "أطفئ الجهاز", "أعد تشغيل الجهاز", "إعادة التشغيل", "إيقاف التشغيل", "الغي الاشتراك", "تأكيد الطلب", "شيل الصورة", "افرغ سلة المهملات", "لا تحفظ"] {
            assert!(risky(s), "{s}");
        }
        for s in ["احفظ الملف", "افتح يوتيوب", "اقرا الرسالة", "امشي حول البيت", "انشراح الصدر", "مسح ضوئي", "اكتب قصة"] {
            assert!(!risky(s), "{s}");
        }
        assert!(ends("اقفل") && ends("أغلق النافذة") && ends("اخرج") && ends("إنهاء البرنامج") && ends("تسجيل خروج") && ends("إيقاف التشغيل"));
        assert!(!ends("احفظ") && !ends("افتح"));
        assert!(wants_to_end("اقفل التبويب ده") && wants_to_end("انهي البرنامج") && wants_to_end("سجل خروج") && !wants_to_end("افتح يوتيوب"));
        for s in ["ايوه", "أيوه، اعمل كده", "نعم", "ماشي", "تمام", "حاضر", "أكيد"] {
            assert!(yes(s), "{s}");
        }
        assert!(!yes("امبارح"));
        for s in ["لا", "لأ", "مش عايز", "مش عاوز كده", "وقف", "وقفي", "إلغاء", "الغي ده", "خلاص", "بلاش", "استنى", "كفاية"] {
            assert!(no(s), "{s}");
        }
        assert!(!no("لا شيء") && !no("كمل"));
    }
    #[test]
    fn arabic_router() {
        let b = |s: &str| browser_steps(s, "Google Chrome", &[]);
        let key = |k: &str| Some(vec![Step::Key(k.into(), 1)]);
        let go = |q: &str| Some(vec![Step::Key("address".into(), 1), Step::Type(q.into()), Step::Key("enter".into(), 1)]);
        assert_eq!(b("افتح تبويب جديد"), key("newtab"));
        assert_eq!(b("افتح تاب جديد"), key("newtab"));
        assert_eq!(b("افتح يوتيوب"), go("youtube.com"));
        assert_eq!(b("روح ليوتيوب"), go("youtube.com"));
        assert_eq!(b("روح على واتساب"), go("web.whatsapp.com"));
        assert_eq!(b("روح إلى جيت هب"), go("github.com"));
        assert_eq!(b("افتح موقع example.com"), go("example.com"));
        assert_eq!(b("افتح example.com"), go("example.com"));
        assert_eq!(b("ابحث عن افضل مطاعم في القاهرة"), go("افضل مطاعم في القاهرة"));
        assert_eq!(b("دور على القطط"), go("القطط"));
        assert_eq!(b("ابحث في جوجل عن الطقس"), go("الطقس"));
        assert_eq!(b("افتح تبويب جديد وابحث عن ويكيبيديا"), Some(vec![Step::Key("newtab".into(), 1), Step::Key("address".into(), 1), Step::Type("wikipedia.org".into()), Step::Key("enter".into(), 1)]));
        assert_eq!(b("بدل التبويب"), key("nexttab"));
        assert_eq!(b("التبويب اللي بعده"), key("nexttab"));
        assert_eq!(b("غير التاب"), key("nexttab"));
        assert_eq!(b("التبويب اللي قبله"), key("prevtab"));
        assert_eq!(b("كبر الشاشة"), key("f"));
        assert_eq!(b("ملء الشاشة"), key("f"));
        assert_eq!(b("اخرج من ملء الشاشة"), key("escape"));
        assert_eq!(b("صغر الشاشة"), key("escape"));
        assert_eq!(b("روح لواتساب وابعت لمسعود قصة عن قطة"),
            Some(vec![Step::Key("address".into(), 1), Step::Type("web.whatsapp.com".into()), Step::Key("enter".into(), 1), Step::Next("ابعت لمسعود قصة عن قطة".into())]));
        assert_eq!(b("افتح الحاسبة"), None, "an app, not a page");
        assert_eq!(browser_steps("افتح يوتيوب", "Calculator", &[]), None);
        assert_eq!(tab_target("روح لتبويب يوتيوب"), Some("youtube".into()));
        assert_eq!(tab_target("افتح تبويب جديد"), None);
        let tabs = vec![Row { role: "tab", name: "YouTube".into(), ..Default::default() }];
        assert_eq!(browser_steps("روح لتبويب يوتيوب وكبر الشاشة", "Google Chrome", &tabs),
            Some(vec![Step::Click(How::Click, To::Row(1)), Step::Key("f".into(), 1)]));
        let apps: Vec<String> = ["Calculator", "Spotify", "Google Chrome"].map(String::from).to_vec();
        let r = |s: &str| reflex(s, &[], &apps);
        assert_eq!(r("افتح تاب جديد"), Some(Reflex::Do(Step::Key("newtab".into(), 1))));
        assert_eq!(r("اقفل التبويب"), Some(Reflex::Do(Step::Key("closetab".into(), 1))));
        assert_eq!(r("احفظ"), Some(Reflex::Do(Step::Key("save".into(), 1))));
        assert_eq!(r("انسخ"), Some(Reflex::Do(Step::Key("copy".into(), 1))));
        assert_eq!(r("لو سمحت، افتح الحاسبة"), Some(Reflex::Open("Calculator".into())));
        assert_eq!(r("شغل سبوتيفاي"), Some(Reflex::Open("Spotify".into())));
        assert_eq!(r("امسح كل حاجة"), Some(Reflex::Empty));
    }
    #[test]
    fn blanks_are_left_out() {
        let mut b = Blanks::default();
        let mut s = String::new();
        for p in [" \nHi Sam", ",\n\nThanks,\n[Yo", "ur Na", "me]", "\n[ ] milk\n[x] eggs [note"] {
            s += &b.piece(p);
        }
        s += &b.rest();
        assert_eq!(s, "Hi Sam,\n\nThanks,\n\n[ ] milk\n[x] eggs [note");
    }
}
