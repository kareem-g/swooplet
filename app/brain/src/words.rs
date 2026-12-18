//! Prompts, the list of what is on the screen, and the model's answers.
//! The prompts and the list must stay the same as in training (train/omni_train.py, train/omni_data.py).
use crate::guard::Intent;
use crate::net::Hint;
use std::collections::HashMap;

pub const HEAD: &str = "<|im_start|>system\nYou control the computer. Answer only with actions.<|im_end|>\n<|im_start|>user\n";
pub const SAID: &str = "The person said:";
pub const ANSWER: &str = "<|im_end|>\n<|im_start|>assistant\n<think></think>";
pub const WRITER: &str = "You write text that is typed straight into the app the person has open. Reply with only that text, with no introduction, no explanation and no markdown. Use exactly what the person gave you and keep it short. Lists have one item per line. Emails start with the greeting and end with a short closing. Never invent names, times or facts; leave them out.";
/// Natural conversation: no hardcoded command mapping, just the model's answer.
pub const REPLIER: &str = "You are Swooplet, a warm and capable computer assistant running on the person's own computer. You can hear the person when they speak (their speech is transcribed for you) and you can see their screen and any image they paste. Reply naturally and briefly to whatever they say, in their language. Answer their question or request as well as you can from your own knowledge, and from what is on the screen or in the image. Do not output action syntax, command names, JSON or markdown unless they ask for formatting. Never say you cannot hear the person, because their speech reaches you as text. Never say you are a list of programmed phrases; just give the pure answer.";
pub fn reply_prompt(what: &str) -> String {
    format!("<|im_start|>system\n{REPLIER}<|im_end|>\n<|im_start|>user\n{}{ANSWER}", safe(what))
}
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
    /// button, field, password field, checkbox, search field, link, tab, menu item, item, text, icon, slider or dropdown
    pub role: &'static str,
    pub name: String,
    pub value: String,
}
#[derive(Clone, Debug, Default)]
pub struct Screen {
    pub app: String,
    /// the front window title, for finding a tab by name
    pub title: String,
    /// unsaved changes in the front window, as the host reports them
    /// (AXDocumentEdited on the Mac); wording is never consulted for this
    pub edited: bool,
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
    /// the planner's typed risk intent for the next committing action;
    /// None is its self-check saying "safe", which never lowers the gate
    Risk(Option<Intent>),
    Next(String),
    Write,
    Tell,
    Look,
    Wait,
    /// save a screenshot of the screen to the computer
    Screenshot,
    /// attach the file at this path in the current app
    Attach(String),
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
        "risk" => Step::Risk(crate::guard::parse_intent(rest)),
        "next" if !rest.is_empty() => Step::Next(rest.to_string()),
        "write" if rest.is_empty() => Step::Write,
        "tell" if rest.is_empty() => Step::Tell,
        "look" if rest.is_empty() => Step::Look,
        "wait" if rest.is_empty() => Step::Wait,
        "screenshot" if rest.is_empty() => Step::Screenshot,
        "attach" | "upload" if !rest.is_empty() => Step::Attach(rest.trim().to_string()),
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
        "zoomin" => ("cmd+=", "ctrl+="),
        "zoomout" => ("cmd+-", "ctrl+-"),
        "zoomreset" => ("cmd+0", "ctrl+0"),
        "fullscreen" => ("ctrl+cmd+f", "f11"),
        "bold" => ("cmd+b", "ctrl+b"),
        "italic" => ("cmd+i", "ctrl+i"),
        "filldown" => ("cmd+d", "ctrl+d"),
        "fillright" => ("cmd+r", "ctrl+r"),
        "deleterow" | "deletecolumn" => ("cmd+-", "ctrl+-"),
        "insertrow" | "insertcolumn" => ("cmd+shift+=", "ctrl+shift+="),
        "currency" => ("ctrl+shift+4", "ctrl+shift+4"),
        "percent" => ("ctrl+shift+5", "ctrl+shift+5"),
        "center" => ("cmd+e", "ctrl+e"),
        "desktop" => ("cmd+f3", "win+d"),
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
        || { let p = plain_words(&part); ["اكتب", "ابعت", "ارسل", "قول", "كلم", "ابحث", "دور"].iter().any(|v| arabic_stem(&p, &[v])) }
}
/// Splits a long request into its steps: "open notes, then type hi and then save it". Words that should be typed or written
/// stay together unless "then" and a new action follow.
pub fn steps_in(said: &str) -> Vec<String> {
    steps_at(said).into_iter().map(|p| p.1).collect()
}
/// The steps and where each of them begins.
pub(crate) fn steps_at(said: &str) -> Vec<(usize, String)> {
    if let Some(parts) = turkish_steps(said) {
        return parts;
    }
    let lower = said.to_lowercase();
    if lower.len() != said.len() {
        return vec![(0, said.trim().into())]; // places in the two texts would not match
    }
    let acts = |s: &str| {
        let first = s.split(|c: char| !c.is_alphanumeric()).find(|w| !w.is_empty());
        first.is_some_and(|w| VERBS.contains(&w))
            // Arabic/Egyptian action first words: افتح، اكتب، دوس، روح، ابعت، شغل، هات...
            || first.is_some_and(|w| {
                let w = normalize_arabic(w);
                let w = w.strip_prefix('و').unwrap_or(&w);
                ["افتح", "اكتب", "دوس", "اضغط", "روح", "ابعت", "ارسل", "شغل", "هات", "اقفل", "احفظ", "انسخ", "الصق", "الزق", "ابحث", "دور", "كبر", "صغر", "انزل", "اطلع", "امسح", "احذف", "اعمل", "حط", "شيل", "وديني", "خدني", "قول", "كلم", "اشتري", "ادفع", "صور", "اقرا", "شوف"].iter().any(|v| w == *v || w.strip_prefix(v).is_some_and(|r| ["ي", "وا", "لي", "ها", "ه"].contains(&r)))
            })
    };
    let (mut out, mut from, mut at): (Vec<(usize, String)>, usize, usize) = (vec![], 0, 0);
    while at < said.len() {
        let rest = &lower[at..];
        // the longest way to say it comes first
        let gap = [", and then ", "; and then ", ". and then ", " and then ", ", then ", "; then ", ". then ", " then ", " and after that ", ". after that ", ", after that ", ". finally ", ", and finally ", ", finally ", " and finally ", ", and ", "; ", ", ",
            // Egyptian/MSA: وبعدين، بعدين، وبعد كده، وبعدها، ثم، واخيرا (with ، or plain)
            "، وبعدين ", " وبعدين ", "، بعدين ", " بعدين ", "، وبعد كده ", " وبعد كده ", "، وبعدها ", " وبعدها ", "، وكمان ", " وكمان ", "، ثم ", " ثم ", "، واخيرا ", " واخيرا ", "، "].into_iter().find(|g| rest.starts_with(g));
        let Some(g) = gap else {
            at += rest.chars().next().map_or(1, char::len_utf8);
            continue;
        };
        let part = lower[from..at].trim();
        let words = writes(part);
        let strong = g.contains("then") || g.contains("after that") || g.contains("finally") || ["بعدين", "بعد كده", "بعدها", "ثم", "اخيرا"].iter().any(|w| g.contains(w));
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
/// The verbs a Turkish command ends with (folded, as in plain_words).
const TR_VERBS: [&str; 30] = [
    "ac", "gec", "git", "don", "gonder", "yaz", "kapat", "sil", "iptal", "dur", "yap", "oynat", "tikla", "bas", "ara", "bul", "goster", "kaydir", "baslat", "calistir", "yenile", "kaydet", "kopyala", "yapistir", "sec", "oku", "dinle", "izle", "gir", "cik",
];
fn tr_has_verb(part: &str) -> bool {
    turkish_stem(&plain_words(part), &TR_VERBS)
}
/// Splits a Turkish request into its steps. Turkish puts the verb last, so
/// " ve " (and) or a comma is a step boundary only when the words before it
/// already hold a verb and the words after it hold one too: "Chrome'da yeni
/// sekme aç ve YouTube'u aç" is two steps, "kedi ve köpek hakkında hikaye
/// gönder" is one. None when it is not Turkish at all.
fn turkish_steps(said: &str) -> Option<Vec<(usize, String)>> {
    let folded = normalize_turkish(said);
    if !tr_has_verb(said) || !(said.chars().any(|c| "çğışöüÇĞİŞÖÜ".contains(c)) || [" ve ", " sekme", "tarayici", "ana ekran"].iter().any(|w| folded.contains(w))) {
        return None;
    }
    // char by char, because folding changes byte lengths; byte offsets are
    // kept alongside so the steps are cut from the original words
    let orig: Vec<char> = said.chars().collect();
    let fold: Vec<char> = orig.iter().map(|c| normalize_turkish(&c.to_string()).chars().next().unwrap_or(*c)).collect();
    let bytes: Vec<usize> = said.char_indices().map(|(i, _)| i).chain([said.len()]).collect();
    let seps: Vec<Vec<char>> = [", sonra ", " sonra ", ", ardindan ", " ardindan ", ", ve ", " ve ", ", "].iter().map(|g| g.chars().collect()).collect();
    let sep_at = |i: usize| seps.iter().find(|g| fold[i..].starts_with(g)).map(|g| g.len());
    let text = |a: usize, b: usize| said[bytes[a]..bytes[b]].to_string();
    let (mut bounds, mut from, mut i) = (Vec::new(), 0, 0);
    while i < orig.len() {
        match sep_at(i) {
            Some(n) if i > from => {
                let next = i + n;
                let after = (next..orig.len()).find(|j| sep_at(*j).is_some()).unwrap_or(orig.len());
                if tr_has_verb(&text(from, i)) && tr_has_verb(&text(next, after)) {
                    bounds.push((i, next));
                    from = next;
                }
                i = next;
            }
            _ => i += 1,
        }
    }
    if bounds.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    let mut start = 0;
    for (end, next) in bounds {
        out.push((bytes[start], text(start, end).trim().trim_end_matches(',').trim().to_string()));
        start = next;
    }
    out.push((bytes[start], text(start, orig.len()).trim().to_string()));
    out.retain(|p| !p.1.is_empty());
    (out.len() > 1).then_some(out)
}
/// Arabic as people type and say it, made one way for matching only (never shown):
/// no diacritics or tatweel, Arabic-Indic digits as ASCII, إ/أ/آ as ا, ة as ه, ى as ي.
pub(crate) fn normalize_arabic(s: &str) -> String {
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
/// Lowercase as Turkish wants it: I is ı and İ is i (Rust's to_lowercase
/// gives i and i + a combining dot, which would never match a keyword).
pub(crate) fn lower_tr(s: &str) -> String {
    s.chars().flat_map(|c| match c {
        'I' => "ı".chars().collect::<Vec<_>>(),
        'İ' => vec!['i'],
        c => c.to_lowercase().collect(),
    }).collect()
}
/// Turkish made one way for matching only (never shown): Turkish lowercase,
/// then the diacritics folded away (ç ğ ı ö ş ü -> c g i o s u), because
/// speech and keyboards often drop them ("gonder", "tarayici", "ac").
/// Keywords below are written in this folded form.
fn normalize_turkish(s: &str) -> String {
    lower_tr(s).chars().map(|c| match c {
        'ç' => 'c', 'ğ' => 'g', 'ı' => 'i', 'ö' => 'o', 'ş' => 's', 'ü' => 'u',
        'â' => 'a', 'î' => 'i', 'û' => 'u',
        c => c,
    }).collect()
}
/// A word of `s` (from plain_words) is one of these Turkish stems, with what
/// Turkish sticks on an imperative ("gönderin", "silin", "açın", "durun",
/// "gönderebilir misin"). The suffix list keeps look-alikes out: "silgi"
/// (eraser) is not "sil", "durum" (status) is not "dur", "gece" (night)
/// is not "geç", "ödev" (homework) is not "öde".
fn turkish_stem(s: &str, stems: &[&str]) -> bool {
    const SUFFIX: [&str; 24] = ["", "in", "iniz", "un", "unuz", "sin", "siniz", "elim", "ebilir", "ebilirsin", "ebilir misin", "me", "meyi", "mek", "mesi", "mesini", "dim", "din", "di", "misin", "misiniz", "sana", "iver", "iverin"];
    s.split_whitespace().any(|w| stems.iter().any(|st| w.strip_prefix(st).is_some_and(|r| SUFFIX.contains(&r))))
}
fn plain_words(s: &str) -> String {
    // "don't" stays one word; a Turkish apostrophe separates the suffix
    // from the name ("Mesut'a" -> "mesut a", "Chrome'da" -> "chrome da").
    let s = s.replace("n't", "nt").replace("n\u{2019}t", "nt");
    let s: String = normalize_arabic(&normalize_turkish(&s)).chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
    format!(" {} ", s.split_whitespace().collect::<Vec<_>>().join(" "))
}
/// A word of `s` (from plain_words) is one of these Arabic stems, with what Arabic
/// sticks on: و/ف in front ("واحذف"), a pronoun or ي/وا behind ("احذفها", "ابعتي").
/// The suffix list keeps look-alikes out: "انشراح" is not "انشر", "اقفال" is not "اقفل".
fn arabic_stem(s: &str, stems: &[&str]) -> bool {
    s.split_whitespace().any(|w| {
        let w = w.strip_prefix(['و', 'ف']).filter(|r| stems.iter().any(|st| r.starts_with(st))).unwrap_or(w);
        stems.iter().any(|st| w.strip_prefix(st).is_some_and(|r| ["", "ه", "ها", "هم", "ي", "يه", "وه", "يها", "وا", "ني", "نا", "ك", "كم", "لي", "له", "لها", "لهم", "لنا", "ولي", "وله"].contains(&r)))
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
    const RISKY_AR: [&str; 26] = [
        "احذف", "حذف", "امسح", "شيل", "ابعت", "ارسل", "ارسال", "ادفع", "دفع", "اشتري", "اشتر", "انشر",
        "اقفل", "اغلق", "اطفي", "ريستارت", "اشترك", "تحويل", "فورمات", "افرغ", "فضي",
        // Egyptian: ارمي (throw away), فرمت, ودي الفلوس is a phrase below (ودي alone is just "take")
        "ارمي", "فرمت", "امسحلي", "احذفلي", "ادفعلي",
    ];
    const RISKY_AR_PHRASES: [&str; 46] = [
        "سجل خروج", "تسجيل خروج", "تسجيل الخروج", "اعد تشغيل", "اعاده تشغيل", "اعد التشغيل", "اعاده التشغيل",
        "ايقاف التشغيل", "ايقاف تشغيل", "الغاء الاشتراك", "الغي الاشتراك", "الغي التثبيت", "ازاله التطبيق",
        "تاكيد الطلب", "اطلب الان", "اكمل الشراء", "اتمام الشراء", "حول المبلغ", "حول الفلوس",
        "اعاده ضبط المصنع", "ضبط المصنع", "لا تحفظ",
        // Egyptian: send/transfer the money, confirm/cancel the order or booking,
        // remove the app, don't save it, pay now
        "ابعت الفلوس", "ابعت فلوس", "ودي الفلوس", "ودي فلوس", "حول لي", "حولي الفلوس",
        "اكد الطلب", "تاكيد الحجز", "اكد الحجز", "الغي الطلب", "الغي الحجز",
        "شيل التطبيق", "شيل البرنامج", "امسح التطبيق", "امسح البرنامج",
        "متحفظش", "ما تحفظش", "ادفع دلوقتي", "اشتري دلوقتي", "خلص الشراء", "خلص الدفع",
        "فضي سله المهملات", "فضي الزباله", "امسح كل حاجه",
    ];
    // Turkish, folded as in plain_words: delete, send, pay, close, confirm,
    // publish, reset, empty, remove, and the phrases that mean the same
    // (buy, place the order, log out, restart, don't save, factory reset).
    const RISKY_TR: [&str; 16] = [
        "sil", "gonder", "ode", "kapat", "onayla", "yayinla", "sifirla", "bosalt",
        "kaldir", "formatla", "havale", "paylas", "temizle", "sonlandir", "durdur", "iptal",
    ];
    const RISKY_TR_PHRASES: [&str; 14] = [
        "satin al", "siparis ver", "siparisi onayla", "odeme yap", "cikis yap", "oturumu kapat",
        "yeniden baslat", "bilgisayari kapat", "kaydetme", "fabrika ayarlarina don", "copu bosalt",
        "aboneligi iptal", "abone ol", "para gonder",
    ];
    RISKY.iter().any(|r| s.contains(&format!(" {r} "))) || s == " post "
        || arabic_stem(&s, &RISKY_AR) || RISKY_AR_PHRASES.iter().any(|r| s.contains(&format!(" {r} ")))
        || turkish_stem(&s, &RISKY_TR) || RISKY_TR_PHRASES.iter().any(|r| s.contains(&format!(" {r} ")))
}
/// Would this name or these keys end a program, a window or the person's session?
pub fn ends(s: &str) -> bool {
    let s = s.to_lowercase();
    if ["cmd+q", "ctrl+q", "cmd+w", "ctrl+w", "alt+f4", "cmd+shift+w", "ctrl+shift+w", "ctrl+f4"].contains(&s.as_str()) || ["quit", "exit", "close", "log off", "shutdown"].iter().any(|e| s.strip_prefix(e).is_some_and(|r| !r.starts_with(char::is_alphanumeric))) {
        return true;
    }
    // Turkish first word: kapat (close), çık (exit), sonlandır (end), log out, shut down.
    let p = plain_words(&s);
    if turkish_stem(p.split_whitespace().next().unwrap_or(""), &["kapat", "cik", "sonlandir", "durdur"])
        || ["cikis yap", "oturumu kapat", "bilgisayari kapat"].iter().any(|e| p.starts_with(&format!(" {e} "))) {
        return true;
    }
    // Arabic first word: اقفل/اغلق (close), اخرج/خروج (exit), انهي/انهاء (end/quit), log out, shut down.
    ["اقفل", "قفل", "اغلق", "اغلاق", "الاغلاق", "اخرج", "خروج", "الخروج", "انهي", "انهاء", "الانهاء"].iter().any(|st| {
        p.starts_with(&format!(" {st} ")) || ["ه", "ها", "ي", "وا"].iter().any(|r| p.starts_with(&format!(" {st}{r} ")))
    }) || ["سجل خروج", "تسجيل خروج", "تسجيل الخروج", "ايقاف التشغيل"].iter().any(|e| p.starts_with(&format!(" {e} ")))
}
/// Did the person speak about ending something?
pub fn wants_to_end(said: &str) -> bool {
    let s = plain_words(said);
    ["quit", "exit", "close", "leave", "shut", "get rid", "done with", "finished with", "get out", "kill", "log off", "end it", "end this", "end the program", "end the app"].iter().any(|w| s.contains(&format!(" {w} ")))
        || ["cmd q", "ctrl q", "cmd w", "ctrl w", "alt f4", "control w", "control q", "command w", "command q"].iter().any(|k| s.contains(k))
        || arabic_stem(&s, &["اقفل", "قفل", "اغلق", "اخرج", "خروج", "انهي", "انهاء", "اطفي"])
        || [" اخرج بره ", " اطلع بره ", " اقفلها ", " قفلها "].iter().any(|w| s.contains(w))
        || ["سجل خروج", "تسجيل خروج", "تسجيل الخروج"].iter().any(|w| s.contains(&format!(" {w} ")))
        || turkish_stem(&s, &["kapat", "cik", "sonlandir"])
        || ["cikis yap", "oturumu kapat"].iter().any(|w| s.contains(&format!(" {w} ")))
}
pub fn yes(s: &str) -> bool {
    let s = plain_words(s);
    [" yes ", " yeah ", " yep ", " yup ", " sure ", " ok ", " okay ", " do it ", " go ahead ", " confirm ", " please do "].iter().any(|y| s.starts_with(y))
        // ايوه/ايوا/اه, نعم, ماشي, تمام, حاضر, اكيد, موافق, صح, يلا, اعملها, اوكي
        || [" ايوه ", " ايوا ", " اه ", " نعم ", " ماشي ", " تمام ", " حاضر ", " اكيد ", " موافق ", " صح ", " يلا ", " اعملها ", " اعمل كده ", " اوكي ",
            " طبعا ", " نفذ ", " اعمل ", " تمام كده ", " ماشي كده ", " ايوه اعملها ", " خلاص اعملها ", " موافق اعملها "].iter().any(|y| s.starts_with(y))
        || [" ايوه ", " ايوا ", " اه ", " نعم ", " ماشي ", " تمام ", " حاضر ", " اكيد ", " موافق ", " صح ", " يلا ", " اعملها ", " اعمل كده ", " اوكي "].iter().any(|y| s.starts_with(y))
        // Turkish: evet, tamam, olur, onayla, and the deed itself said back
        // as the answer ("gönder" to "send this?", "sil" to "delete this?")
        || [" evet ", " tamam ", " olur ", " onayla ", " onayliyorum ", " hadi ", " elbette ", " tabii ", " kesinlikle ", " yap ", " gonder ", " sil ", " kapat "].iter().any(|y| s.starts_with(y))
}
pub fn no(s: &str) -> bool {
    let s = plain_words(s);
    if s.starts_with(" لا شيء ") {
        return false; // "nothing", not a refusal
    }
    // لا/لأ, مش عايز/عاوز, وقف, الغاء/الغي, خلاص, بلاش, استنى, كفاية, متعملش, سيبه
    let first = s.split_whitespace().next().unwrap_or("");
    [" no ", " nope ", " stop ", " cancel ", " dont ", " never mind ", " nevermind "].iter().any(|n| s.starts_with(n))
        || [" لا ", " مش عايز ", " مش عاوز ", " الغاء ", " خلاص ", " بلاش ", " استني ", " كفايه ", " متعملش ", " ما تعملش ", " سيبه ", " سيبها ",
            " مش دلوقتي ", " سيبك ", " استني شويه ", " لا متعملش ", " ابدا ", " مش موافق ", " لا بلاش "].iter().any(|n| s.starts_with(n))
        || arabic_stem(first, &["وقف", "الغي"])
        // Turkish: hayır, dur, iptal et, vazgeç, yapma/gönderme/silme, olmaz, bekle
        || [" hayir ", " iptal ", " iptal et ", " vazgec ", " yapma ", " gonderme ", " silme ", " kapatma ", " olmaz ", " bekle ", " istemiyorum ", " dur dur "].iter().any(|n| s.starts_with(n))
        || turkish_stem(first, &["dur"])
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
/// The app a folded Turkish sentence asks for, if it is installed:
/// "hesap makinesini ac", "whatsapp a git", "mavi chromium tarayicisina gec",
/// "chrome da yeni sekme ac", "tarayiciya gec" (the browser, blue first
/// when the person said blue: that is Chromium's icon).
fn turkish_app(tr: &str, all_apps: &[String]) -> Option<String> {
    let words: Vec<&str> = tr.split_whitespace().collect();
    let verb = words.last().copied().unwrap_or("");
    let open = ["ac", "baslat", "calistir"].contains(&verb);
    let go = ["gec", "git", "don", "gir"].contains(&verb);
    if !open && !go && !tr.ends_with("yeni sekme ac") {
        return None;
    }
    // what is named: everything before the verb, minus the case suffix the
    // apostrophe left behind, colours and "tarayici" itself
    let mut name: Vec<&str> = words[..words.len().saturating_sub(1)].to_vec();
    if tr.ends_with("yeni sekme ac") {
        name.truncate(name.len().saturating_sub(2));
    }
    while name.last().is_some_and(|w| ["a", "e", "i", "u", "da", "de", "ya", "ye", "yi", "yu", "ni", "nu", "sina", "sine", "sini", "sunu", "tarayicisina", "tarayicisine", "tarayiciya", "tarayiciyi", "uygulamasini", "uygulamasina", "programini", "yeni", "sekme"].contains(w)) {
        name.pop();
    }
    while name.first().is_some_and(|w| ["mavi", "kirmizi", "yesil", "sari", "turuncu", "mor", "siyah", "beyaz", "bu", "su", "o"].contains(w)) {
        name.remove(0);
    }
    let blue = tr.starts_with("mavi ");
    let joined = name.join(" ");
    let apps: &[&str] = match joined.as_str() {
        "hesap makinesi" | "hesap makinesini" => &["Calculator"],
        "notlar" | "notlari" => &["Notes"],
        "ayarlar" | "ayarlari" => &["Settings", "System Settings"],
        "fotograflar" | "resimler" => &["Photos"],
        "mesajlar" => &["Messages"],
        "takvim" | "takvimi" => &["Calendar"],
        "posta" | "e posta" | "eposta" | "mail" => &["Mail"],
        "dosyalar" => &["Files", "Finder"],
        "muzik" | "muzigi" => &["Music"],
        "haritalar" => &["Maps"],
        "saat" | "saati" => &["Clock"],
        "hava durumu" => &["Weather"],
        "kamera" | "kamerayi" => &["Camera"],
        "tarayici" | "tarayiciyi" | "tarayicisina" | "" if go || tr.ends_with("yeni sekme ac") => {
            if blue { &["Chromium", "Google Chrome", "Firefox", "Safari", "Brave", "Microsoft Edge"] }
            else { &["Google Chrome", "Chromium", "Firefox", "Safari", "Brave", "Microsoft Edge"] }
        }
        "chrome" | "google chrome" => &["Google Chrome", "Chromium"],
        "chromium" => &["Chromium", "Google Chrome"],
        "firefox" => &["Firefox"],
        "safari" => &["Safari"],
        _ => &[],
    };
    if let Some(a) = apps.iter().find_map(|c| all_apps.iter().find(|a| a.eq_ignore_ascii_case(c))) {
        return Some(a.clone());
    }
    if joined.is_empty() || ["video", "sekme", "sayfa", "site", "ana ekran", "masaustu", "tam ekran"].contains(&joined.as_str()) {
        return None;
    }
    // an installed app named as it is, with its case suffix stuck on
    // ("whatsappi", "spotify i", "hesap makinesini" handled above)
    let bare = joined.trim_end_matches(['i', 'u', 'a', 'e']);
    all_apps.iter().find(|a| normalize_turkish(a) == joined || normalize_turkish(a) == bare).cloned()
        .or_else(|| sounds_like(bare, all_apps).cloned())
}
pub fn reflex(said: &str, rows: &[Row], all_apps: &[String]) -> Option<Reflex> {
    let t = lower_tr(said).replace(", ", " ");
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
        "zoom in" | "make it bigger" => "key zoomin",
        "zoom out" | "make it smaller" => "key zoomout",
        "reset zoom" | "normal size" => "key zoomreset",
        "fullscreen" | "full screen" | "make it fullscreen" => "key fullscreen",
        "exit fullscreen" | "leave fullscreen" => "key escape",
        "next tab" | "switch tab" => "key nexttab",
        "previous tab" => "key prevtab",
        _ => to_the_end(t),
    };
    if !line.is_empty() {
        return Some(Reflex::Do(parse_line(line)));
    }
    let tr_line = match t {
        "aşağı kaydır" | "asagi kaydir" => "scroll down 5",
        "yukarı kaydır" | "yukari kaydir" => "scroll up 5",
        "yakınlaştır" | "yakinlastir" => "key zoomin",
        "uzaklaştır" | "uzaklastir" => "key zoomout",
        "sonraki sekme" | "sekme değiştir" | "sekme degistir" => "key nexttab",
        "önceki sekme" | "onceki sekme" => "key prevtab",
        "sekmeyi kapat" | "sekme kapat" => "key closetab",
        "geri git" => "key back",
        "ileri git" => "key forward",
        "tam ekran" => "key fullscreen",
        "tam ekrandan çık" | "tam ekrandan cik" => "key escape",
        "kopyala" => "key copy",
        "yapıştır" | "yapistir" => "key paste",
        _ => "",
    };
    if !tr_line.is_empty() {
        return Some(Reflex::Do(parse_line(tr_line)));
    }
    // The same reflexes in Arabic (MSA and Egyptian), matched normalized.
    let mut ar = normalize_arabic(t).replace('،', " ");
    ar = ar.split_whitespace().collect::<Vec<_>>().join(" ");
    ar = ar.trim_end_matches(['.', '!', ',', '؟']).trim().to_string();
    for p in ["لو سمحت ", "من فضلك ", "يلا ", "معلش ", "بعد اذنك ", "يا سويبلت ", "سويبلت "] {
        ar = ar.strip_prefix(p).unwrap_or(&ar).trim_start().to_string();
    }
    for p in [" لو سمحت", " من فضلك", " معلش", " بعد اذنك"] {
        ar = ar.strip_suffix(p).unwrap_or(&ar).trim_end().to_string();
    }
    let ar_line = match ar.as_str() {
        "افتح تبويب جديد" | "افتح تاب جديد" | "اعمل تبويب جديد" | "اعمل تاب جديد" | "تبويب جديد" | "تاب جديد" => "key newtab",
        "اقفل التبويب" | "اقفل التاب" | "اغلق التبويب" | "اقفل التبويب ده" | "اقفل التاب ده" => "key closetab",
        "ارجع" | "ارجع لورا" | "رجوع" => "key back",
        "روح لقدام" | "لقدام" => "key forward",
        "حدث الصفحه" | "ريفريش" | "اعمل ريفريش" | "حدثها" => "key reload",
        "انسخ" | "انسخها" | "انسخه" | "انسخ ده" | "خد كوبي" | "اعمل كوبي" => "key copy",
        "الصق" | "الصقها" | "الصقه" | "الزق" | "الزقها" | "الزقه" | "حطها هنا" | "اعمل بيست" => "key paste",
        "تراجع" | "ارجع خطوه" | "رجع اللي عملته" | "اعمل اندو" => "key undo",
        "احفظ" | "احفظها" | "احفظ الملف" | "سيف" | "اعمل سيف" | "سيفها" => "key save",
        "حدد الكل" | "حدد كل حاجه" | "اختار الكل" | "علم علي الكل" | "حدد كله" => "key selectall",
        "انزل" | "انزل تحت" | "انزل لتحت" | "سكرول لتحت" | "نزل الصفحه" => "scroll down 5",
        "اطلع" | "اطلع فوق" | "اطلع لفوق" | "سكرول لفوق" | "طلع الصفحه" => "scroll up 5",
        "انتر" | "دوس انتر" | "اضغط انتر" | "دوس علي انتر" => "key enter",
        "اسكيب" | "دوس اسكيب" | "اضغط اسكيب" => "key escape",
        "هات تاب جديد" | "هات تبويب جديد" | "افتحلي تاب جديد" => "key newtab",
        "شيل التاب ده" => "key closetab",
        "رفرش" | "اعمل رفرش" | "حدث" => "key reload",
        "قصها" | "اقصها" | "اقص" => "key cut",
        "كبر" | "زوم ان" | "كبر الصفحه" => "key zoomin",
        "صغر" | "زوم اوت" | "صغر الصفحه" => "key zoomout",
        "الحجم الطبيعي" => "key zoomreset",
        "ملء الشاشه" | "الشاشه الكامله" | "كبر الشاشه" => "key fullscreen",
        "اخرج من ملء الشاشه" | "صغر الشاشه" => "key escape",
        "التبويب اللي بعده" | "التاب اللي بعده" | "بدل التبويب" | "بدل التاب" => "key nexttab",
        "التبويب اللي قبله" | "التاب اللي قبله" => "key prevtab",
        _ => "",
    };
    if !ar_line.is_empty() {
        return Some(Reflex::Do(parse_line(ar_line)));
    }
    if ["امسح كل حاجه", "احذف كل حاجه", "امسح الكل", "احذف الكل", "امسح كل شيء", "احذف كل شيء"].contains(&ar.as_str()) {
        return Some(Reflex::Empty);
    }
    // "افتح الحاسبة" / "شغل سبوتيفاي": an app named in Arabic, if it is installed.
    if let Some(name) = ["افتح ", "شغل ", "هات ", "افتحلي ", "شغلي "].iter().find_map(|v| ar.strip_prefix(v)) {
        let name = name.strip_suffix(" ابلكيشن").or(name.strip_suffix(" تطبيق")).unwrap_or(name);
        let apps: &[&str] = match name {
            "الحاسبه" | "حاسبه" | "الاله الحاسبه" => &["Calculator"],
            "الملاحظات" | "ملاحظات" | "النوتس" | "نوتس" => &["Notes"],
            "المسدجات" | "مسدجات" => &["Messages"],
            "الكروم" => &["Google Chrome", "Chromium"],
            "الترمينال" | "التيرمنال" => &["Terminal", "GNOME Terminal", "Console"],
            "الفيس" | "الفيسبوك" => &["Facebook"],
            "الانستا" | "انستا" => &["Instagram"],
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
    if ["ايه اللي علي الشاشه", "ايه اللي علي الشاشه دي", "شايف ايه", "ايه ده", "ايه اللي قدامي", "اوصف الشاشه", "قوللي شايف ايه", "ماذا علي الشاشه", "ماذا تري"].contains(&ar.trim_end_matches('؟').trim()) {
        return Some(Reflex::Do(Step::Tell));
    }
    // The same reflexes in Turkish, matched folded. The verb comes last:
    // "yeni sekme aç", "ana ekrana geç", "hesap makinesini aç".
    let mut tr = normalize_turkish(t).replace(['\'', '\u{2019}'], " ");
    tr = tr.split_whitespace().collect::<Vec<_>>().join(" ");
    tr = tr.trim_end_matches(['.', '!', ',', '?']).trim().to_string();
    for p in ["lutfen ", "hadi "] {
        tr = tr.strip_prefix(p).unwrap_or(&tr).trim_start().to_string();
    }
    tr = tr.strip_suffix(" lutfen").unwrap_or(&tr).trim_end().to_string();
    let tr_line = match tr.as_str() {
        "yeni sekme ac" | "yeni sekme" | "sekme ac" => "key newtab",
        "sekmeyi kapat" | "bu sekmeyi kapat" | "sekme kapat" => "key closetab",
        "geri git" | "geri don" | "onceki sayfa" => "key back",
        "ileri git" | "sonraki sayfa" => "key forward",
        "sayfayi yenile" | "yenile" | "sayfa yenile" => "key reload",
        "kopyala" | "bunu kopyala" => "key copy",
        "yapistir" | "bunu yapistir" => "key paste",
        "geri al" => "key undo",
        "yinele" | "ileri al" => "key redo",
        "kaydet" | "dosyayi kaydet" | "bunu kaydet" => "key save",
        "tumunu sec" | "hepsini sec" => "key selectall",
        "kes" | "bunu kes" => "key cut",
        "asagi kaydir" | "asagi in" => "scroll down 5",
        "yukari kaydir" | "yukari cik" => "scroll up 5",
        "entera bas" | "enter a bas" | "enter" => "key enter",
        "ana ekrana gec" | "ana ekrana don" | "ana ekrana git" | "ana ekran" | "masaustune gec" | "masaustune don" | "masaustune git" | "masaustunu goster" => "key desktop",
        "tam ekran yap" | "tam ekran" | "videoyu tam ekran yap" => "key f",
        "tam ekrandan cik" | "tam ekrani kapat" => "key escape",
        _ => "",
    };
    if !tr_line.is_empty() {
        return Some(Reflex::Do(parse_line(tr_line)));
    }
    // "bir video aç": which video is for the model's eyes, in English
    if ["bir video ac", "video ac", "bir video oynat", "video oynat", "videoyu ac", "videoyu oynat"].contains(&tr.as_str()) {
        return Some(Reflex::Do(Step::Next("click a video".into())));
    }
    if ["her seyi sil", "tumunu sil", "hepsini sil", "her seyi temizle"].contains(&tr.as_str()) {
        return Some(Reflex::Empty);
    }
    // A Turkish app ask: "<app>'ı aç", "<app>'a geç", "mavi Chromium
    // tarayıcısına geç", "Chrome'da yeni sekme aç" (the browser itself,
    // when it is not in front; in front, browser_steps does the tab).
    if let Some(app) = turkish_app(&tr, all_apps) {
        if !rows.iter().any(|r| r.role != "app" && normalize_turkish(&r.name) == normalize_turkish(&app)) {
            return Some(Reflex::Open(app));
        }
    }
    // "<name>'a tıkla": the thing named, if it is on the list once
    if let Some(name) = [" tikla", " bas"].iter().find_map(|v| tr.strip_suffix(v)) {
        let name = name.trim().trim_end_matches(['a', 'e']).trim();
        let name = ["dugmesine", "dugmeye", "butonuna", "butona"].iter().find_map(|d| name.strip_suffix(d)).map_or(name, str::trim);
        if let Some(n) = named(name, rows) {
            return Some(Reflex::Do(Step::Click(How::Click, To::Row(n))));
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
        "انستا" | "الانستا" => "instagram.com",
        "فيس" | "الفيس" => "facebook.com",
        "واتس" | "الواتس" => "web.whatsapp.com",
        "تيكتوك" => "tiktok.com",
        "لينكد ان" => "linkedin.com",
        "اكس" => "x.com",
        "جوجل مابس" | "خرايط جوجل" => "maps.google.com",
        "ترجمه جوجل" => "translate.google.com",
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
        let w = norm[i].strip_prefix('و').filter(|r| ["ابحث", "دور", "افتح", "روح", "اذهب", "ادخل", "شغل", "فتش", "وديني", "خدني", "شوفلي", "هاتلي"].iter().any(|v| verb(r, v))).unwrap_or(&norm[i]);
        // ابحثلي/دورلي/افتحلي: the لي of "for me" stuck to the verb
        let w = ["ابحث", "دور", "افتح", "شغل"].iter().find(|v| w.strip_prefix(**v).is_some_and(|r| r == "لي" || r == "لنا")).map_or(w, |v| *v);
        let (kind, mut j) = if verb(w, "ابحث") || verb(w, "فتش") || verb(w, "شوفلي") || verb(w, "شوف") && norm.get(i + 1).is_some_and(|t| t == "لي") {
            ("search", i + 1 + usize::from(norm.get(i + 1).is_some_and(|t| t == "عن" || t == "علي")))
        } else if verb(w, "دور") && norm.get(i + 1).is_some_and(|t| t == "علي" || t == "عن") {
            ("search", i + 2)
        } else if verb(w, "افتح") || verb(w, "شغل") || verb(w, "هاتلي") || verb(w, "هات") && norm.get(i + 1).is_some_and(|t| !arabic_site(t).is_empty()) {
            ("open", i + 1 + usize::from(norm.get(i + 1).is_some_and(|t| t == "لي")))
        } else if verb(w, "روح") || verb(w, "اذهب") || verb(w, "ادخل") || verb(w, "وديني") || verb(w, "خدني") {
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
            if ["وابعت", "وارسل", "وقول", "وكلم", "وابعتله", "وقوله", "وكلمه", "واكتبله"].iter().any(|v| verb(t, v) || t == v) {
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
            let stripped = qn.first().and_then(|f| f.strip_prefix("لل").or_else(|| f.strip_prefix('ل'))).filter(|r| !arabic_site(r).is_empty() || r.contains('.')).map(str::to_string);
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
/// Sites people name in Turkish (folded), as the address bar wants them.
fn turkish_site(name: &str) -> &'static str {
    match name {
        "youtube" => "youtube.com",
        "whatsapp" => "web.whatsapp.com",
        "google" => "google.com",
        "github" => "github.com",
        "facebook" => "facebook.com",
        "instagram" => "instagram.com",
        "telegram" => "web.telegram.org",
        "wikipedia" | "vikipedi" => "wikipedia.org",
        "gmail" => "mail.google.com",
        "reddit" => "reddit.com",
        "netflix" => "netflix.com",
        "spotify" => "open.spotify.com",
        "twitter" => "twitter.com",
        "amazon" => "amazon.com",
        "linkedin" => "linkedin.com",
        "tiktok" => "tiktok.com",
        "chatgpt" => "chatgpt.com",
        "claude" => "claude.ai",
        _ => "",
    }
}
/// The words as said, and the same words folded for matching, with the
/// apostrophe suffix split off ("YouTube'u" -> "youtube" + "u").
fn turkish_tokens(said: &str) -> (Vec<String>, Vec<String>) {
    let orig: Vec<String> = said.split_whitespace().flat_map(|t| {
        let t = t.trim_matches(|c: char| !c.is_alphanumeric() && c != '.' && c != '\'' && c != '\u{2019}').trim_end_matches('.');
        t.split(['\'', '\u{2019}']).map(str::to_string).collect::<Vec<_>>()
    }).filter(|t| !t.is_empty()).collect();
    let norm = orig.iter().map(|t| normalize_turkish(t)).collect();
    (orig, norm)
}
/// What a Turkish "<site>'u aç / <site>'a git / <words> ara" asks the
/// address bar for, and what is left to do after it
/// ("WhatsApp'a git ve Mesut'a ... gönder").
fn turkish_query(said: &str) -> Option<(String, Option<String>)> {
    let (orig, norm) = turkish_tokens(said);
    // a following "ve ... gönder/yaz" is the next step, not part of the site
    let (mut end, mut next) = (norm.len(), None);
    for k in 1..norm.len() {
        if norm[k] == "ve" && turkish_stem(&norm[k + 1..].join(" "), &["gonder", "yaz"]) {
            end = k;
            next = Some(orig[k + 1..].join(" "));
            break;
        }
    }
    let (orig, norm) = (&orig[..end], &norm[..end]);
    // "<words> ara/arat": a search, unless it is "google'da <words> ara"
    if let Some(v) = norm.iter().rposition(|t| ["ara", "arat", "arama"].contains(&t.as_str())) {
        let mut q: Vec<&str> = orig[..v].iter().map(String::as_str).collect();
        let mut qn: Vec<&str> = norm[..v].iter().map(String::as_str).collect();
        while qn.first().is_some_and(|t| ["google", "da", "de", "internette", "webde"].contains(t)) {
            q.remove(0);
            qn.remove(0);
        }
        while qn.last().is_some_and(|t| ["da", "de"].contains(t)) {
            q.pop();
            qn.pop();
        }
        if !q.is_empty() {
            let known = turkish_site(&qn.join(" "));
            return Some((if known.is_empty() { q.join(" ") } else { known.to_string() }, next));
        }
    }
    // the verb is last, or first in "aç youtube"; the site is what is named
    for v in (0..norm.len()).filter(|i| ["ac", "git", "gec", "gir", "don", "ziyaret"].contains(&norm[*i].as_str())) {
        let named: Vec<usize> = if v == 0 { (1..norm.len()).collect() } else { (0..v).collect() };
        let mut qn: Vec<&str> = named.iter().map(|i| norm[*i].as_str()).collect();
        let mut qo: Vec<&str> = named.iter().map(|i| orig[*i].as_str()).collect();
        // drop what is not the name: "chrome da yeni sekme", "acik olan",
        // case suffixes, "sitesi", colours, the browser itself
        let drop = ["da", "de", "a", "e", "i", "u", "ya", "ye", "yi", "yu", "acik", "olan", "bu", "su", "bir", "yeni", "sekme", "sekmesi", "sekmesine", "sekmesini", "sitesi", "sitesini", "sitesine", "sayfasi", "sayfasini", "tarayici", "tarayicisina", "tarayicisine", "chrome", "chromium", "firefox", "safari", "mavi", "ana", "ekran", "ekrana", "masaustu", "masaustune", "video", "videoyu", "tam", "ve", "ac", "git", "gec", "gir", "don"];
        qn.retain(|t| !drop.contains(t));
        qo.retain(|t| !drop.contains(&normalize_turkish(t).as_str()));
        if qn.is_empty() {
            continue;
        }
        let known = turkish_site(&qn.join(" "));
        if !known.is_empty() {
            return Some((known.to_string(), next));
        }
        if qn.len() == 1 && qn[0].contains('.') {
            return Some((qo[0].to_string(), next));
        }
        // "<name> sitesini aç" is name.com; a bare unknown name is an app
        // or a thing on the page, not a page ("bir video aç", "notları aç")
        if norm.iter().any(|t| t.starts_with("site")) && qn.len() == 1 && qn[0].is_ascii() {
            return Some((format!("{}.com", qo[0]), next));
        }
    }
    None
}
/// "tam ekran" asked for, in any of the three languages.
pub fn wants_fullscreen(said: &str) -> bool {
    let low = lower_tr(said);
    let p = plain_words(said);
    low.contains("fullscreen") || low.contains("full screen")
        || p.contains(" tam ekran")
        || p.contains("ملء الشاشه") || p.contains(" الشاشه الكامله ") || p.contains(" فول سكرين ") || p.contains(" شاشه كامله ")
        || (arabic_stem(&p, &["كبر", "صغر", "خلي"]) && (p.contains(" الشاشه ") || p.contains(" الفيديو ") || p.contains("ها ")))
}
/// "bir video aç" after switching tabs: a video is to be opened there.
pub fn wants_video_open(said: &str) -> bool {
    let p = plain_words(said);
    [" bir video ac ", " video ac ", " bir video oynat ", " videoyu ac ", " videoyu oynat ", " open a video ", " play a video "].iter().any(|w| p.contains(w))
}
/// "Mesut'a kedi hakkında kısa bir hikaye gönder": who, and what to write,
/// in English for the writer (the story itself in Turkish, as asked).
/// None when it is not that shape.
pub fn turkish_send(said: &str) -> Option<(String, String)> {
    let (orig, norm) = turkish_tokens(said);
    let v = norm.iter().rposition(|t| turkish_stem(t, &["gonder", "yaz"]))?;
    // "<person>'a/e" comes first; the apostrophe left its suffix behind
    if norm.len() < 4 || !["a", "e", "ya", "ye"].contains(&norm.get(1).map_or("", String::as_str)) {
        return None;
    }
    let person = orig[0].clone();
    let what_norm = norm[2..v].join(" ");
    let what_orig = orig[2..v].join(" ");
    if what_norm.is_empty() {
        return None;
    }
    // the shapes a writer can be told in English; anything else goes as said
    let topic = |t: &str| match t {
        "kedi" => "a cat", "kopek" => "a dog", "kus" => "a bird", "at" => "a horse",
        "deniz" => "the sea", "ask" => "love", "arkadaslik" => "friendship", _ => "",
    };
    let what = if let Some(t) = what_norm.strip_suffix(" hakkinda kisa bir hikaye").filter(|t| !topic(t).is_empty()) {
        format!("a short story about {} in Turkish", topic(t))
    } else if let Some(t) = what_norm.strip_suffix(" hakkinda bir hikaye").filter(|t| !topic(t).is_empty()) {
        format!("a story about {} in Turkish", topic(t))
    } else if what_norm == "kisa bir hikaye" {
        "a short story in Turkish".into()
    } else if what_norm == "bir hikaye" {
        "a story in Turkish".into()
    } else {
        what_orig
    };
    Some((person, what))
}
/// The tab named in "go to the existing YouTube tab", if any.
pub fn tab_target(said: &str) -> Option<String> {
    // "Açık olan YouTube sekmesine git", "YouTube sekmesini aç": the tab
    // named in Turkish, the one already open, never a new one.
    {
        let (_, norm) = turkish_tokens(said);
        for i in 1..norm.len() {
            if !["sekmesine", "sekmesini", "sekmesi", "sekmesine"].contains(&norm[i].as_str()) {
                continue;
            }
            let name = &norm[i - 1];
            if ["yeni", "sonraki", "onceki", "bu", "su", "birinci", "ikinci", "ucuncu"].contains(&name.as_str()) {
                return None;
            }
            let asked = norm.iter().any(|t| ["git", "gec", "ac", "don", "goster"].contains(&t.as_str()))
                || norm.windows(2).any(|w| w == ["acik", "olan"]);
            if !asked {
                return None;
            }
            let site = turkish_site(name);
            if site == "mail.google.com" {
                return Some("gmail".into());
            }
            if !site.is_empty() {
                return Some(site.split('.').find(|l| !["web", "www", "open"].contains(l)).unwrap_or(site).to_string());
            }
            return name.is_ascii().then(|| name.clone());
        }
    }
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
/// A browser task named in the words themselves, whatever is in front now
/// (or even when nothing can be seen): "open new chrome tab and open
/// YouTube site" must work by keyboard without first reading the screen.
/// Returns the browser app to focus first, and the keyboard steps.
pub fn browser_steps_named(said: &str, rows: &[Row]) -> Option<(String, Vec<Step>)> {
    let low = said.to_lowercase();
    let named = [
        ("chromium", "Chromium Web Browser"),
        ("chrome", "Google Chrome"),
        ("firefox", "Firefox"),
        ("brave", "Brave"),
        ("edge", "Microsoft Edge"),
    ]
    .iter()
    .find(|(w, _)| low.contains(w))
    .map(|(_, app)| *app);
    // A site named as a site, or a dotted address, is a browser task even
    // when no browser is named; Chrome is the remembered default here.
    let ar_named = ["كروم", "كروميوم", "فايرفوكس", "المتصفح", "موقع"].iter().any(|w| said.contains(w));
    // Turkish: "Chrome'da yeni sekme aç ve YouTube'a git" / "yeni sekmede youtube aç"
    {
        let low_tr = said.to_lowercase();
        if low_tr.contains("sekme") || low_tr.contains("ana ekran") {
            let site = ["youtube", "whatsapp", "github", "gmail", "telegram", "instagram", "facebook", "reddit", "netflix", "spotify"]
                .iter().find(|w| low_tr.contains(**w));
            if let Some(site) = site {
                let en = format!("open new chrome tab and open {site} site");
                if let Some(steps) = browser_steps(&en, "Google Chrome", rows) {
                    return Some(("Google Chrome".into(), steps));
                }
            }
        }
    }
    let siteish = ar_named || low.contains(" site") || low.contains(" website") || low.split_whitespace().any(|w| {
        let w = w.trim_matches(|c: char| !c.is_alphanumeric() && c != '.');
        w.contains('.') && w.rsplit('.').next().is_some_and(|t| t.len() >= 2 && t.chars().all(|c| c.is_ascii_alphabetic()))
    });
    let app = named.or_else(|| siteish.then_some("Google Chrome"))?;
    browser_steps(said, app, rows).map(|steps| (app.to_string(), steps))
}
pub fn browser_steps(said: &str, app: &str, rows: &[Row]) -> Option<Vec<Step>> {
    let app = app.to_lowercase();
    if !["chrome", "chromium", "firefox", "brave", "edge", "arc", "safari", "opera", "vivaldi"].iter().any(|b| app.contains(b)) {
        return None;
    }
    let lower = lower_tr(said);
    let mut t = lower.trim().trim_end_matches(['.', '!', '?']).trim();
    for p in ["and ", "then ", "also ", "hey ", "okay ", "ok ", "so ", "now ", "please ", "can you ", "could you "] {
        t = t.strip_prefix(p).unwrap_or(t).trim_start_matches([',', ' ']);
    }
    let rest = said.trim().trim_end_matches(['.', '!', '?']).trim();
    let low = t;
    // Arabic, normalized and padded: "افتح تبويب/تاب جديد" is a new tab too.
    let arp = plain_words(said);
    let ar_new_tab = ((arp.contains(" تبويب جديد ") || arp.contains(" تاب جديد ")) && arabic_stem(&arp, &["افتح", "اعمل", "انشي", "هات"])) || arp == " تبويب جديد " || arp == " تاب جديد ";
    // Turkish, folded and padded: "yeni sekme aç" is a new tab too, but
    // "açık olan ... sekmesine git" is the tab that is already there.
    let tr_new_tab = arp.contains(" yeni sekme ") && turkish_stem(&arp, &["ac", "olustur"]);
    let new_tab = (low.contains("new") && low.contains("tab") && ["open", "create", "make", "start"].iter().any(|v| low.starts_with(v) || low.contains(&format!(" {v} ")))) || ar_new_tab || tr_new_tab;
    // what to search for or open, if the person said it in the same breath:
    // "open new chrome tab and open youtube site", "search for x and open the site"
    let query = |s: &str| -> Option<String> {
        let l = s.to_lowercase();
        for v in ["search for ", "search ", "google ", "look up ", "go to ", "visit ", "open "] {
            let mut from = 0;
            while let Some(i) = l[from..].find(v).map(|i| i + from) {
                from = i + v.len();
                let mut q = s[i + v.len()..].trim();
                let mut site = false;
                for end in [" and open the site", " and open it", " and go to it", " and open that", " in a new chrome tab", " in a new chromium tab", " in a new browser tab", " in a new tab", " in chrome", " in the browser", " please", " site", " website"] {
                    if q.to_lowercase().ends_with(end) {
                        site |= end.contains("site") || end.contains("tab");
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
                // "open youtube site" and "search for youtube and open the site" mean the site itself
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
    // "sekmeler arasında geçiş yap", "sonraki sekme", "önceki sekme"
    let tr_next = ["sekmeler arasinda gecis", "sekme degistir", "sekmeyi degistir", "sonraki sekme", "diger sekme", "sekme gec"].iter().any(|w| arp.contains(&format!(" {w} ")));
    let tr_prev = arp.contains(" onceki sekme ");
    if steps.is_empty() && (low.contains("next tab") || low.contains("switch tab") || low.contains("change tab") || ar_next || tr_next) {
        steps.push(Step::Key("nexttab".into(), 1));
    }
    if steps.is_empty() && (low.contains("previous tab") || low.contains("prev tab") || low.contains("last tab") || ar_prev || tr_prev) {
        steps.push(Step::Key("prevtab".into(), 1));
    }
    if steps.is_empty() {
        for (word, n) in [("first", 1), ("second", 2), ("third", 3), ("fourth", 4), ("fifth", 5), ("sixth", 6), ("seventh", 7), ("eighth", 8), ("ninth", 9),
            ("birinci sekme", 1), ("ikinci sekme", 2), ("ucuncu sekme", 3), ("dorduncu sekme", 4), ("besinci sekme", 5), ("altinci sekme", 6), ("yedinci sekme", 7), ("sekizinci sekme", 8), ("dokuzuncu sekme", 9)] {
            if low.contains(&format!("{word} tab")) || low.contains(&format!("tab {n}")) || arp.contains(&format!(" {word} ")) {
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
    let fullscreen = wants_fullscreen(said);
    let (ar_query, ar_next_step) = match arabic_query(rest).or_else(|| turkish_query(rest)) {
        Some((q, n)) => (Some(q), n),
        None => (None, None),
    };
    match query(rest).or(ar_query) {
        Some(q) if steps.is_empty() || new_tab => {
            // A bare name with no dot is a search; the address bar does both.
            // A new tab already has its address bar focused: type straight
            // into it. On the tab that is already there, Ctrl+L focuses the
            // address bar and selects its text itself, so typing replaces
            // it. Neither path ever needs Ctrl+A — sent while the page body
            // has focus, that selects the whole page blue.
            // Ctrl+L even in a fresh tab: proven live, and it selects
            // only the address bar's own text, never the page.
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
            let out = ["exit", "leave", "close", "stop"].iter().any(|v| low.contains(v)) || (ar_full && arabic_stem(&arp, &["اخرج", "الغي", "صغر"]))
                || arp.contains(" tam ekrandan cik ") || arp.contains(" tam ekrani kapat ");
            steps.push(Step::Key(if out { "escape".into() } else { "f".into() }, 1));
            Some(steps)
        }
        _ if !steps.is_empty() => {
            // "...sekmesine git ve bir video aç": on that tab, open a video
            if steps.iter().any(|s| matches!(s, Step::Click(..))) && wants_video_open(said) {
                steps.push(Step::Next("click a video".into()));
            }
            Some(steps)
        }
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
        // named in the words: works even when the screen cannot be read at all
        assert_eq!(browser_steps_named("open new chrome tab and open youtube site", &[]),
            Some(("Google Chrome".into(), vec![Step::Key("newtab".into(), 1), Step::Key("address".into(), 1), Step::Type("youtube.com".into()), Step::Key("enter".into(), 1)])));
        assert_eq!(browser_steps_named("open the calculator", &[]), None);
        // Arabic + Egyptian: same keyboard recipe, no screen needed
        for said in ["افتح تبويب جديد في كروم وافتح موقع يوتيوب", "افتح تاب جديد في الكروم وافتح موقع يوتيوب"] {
            assert_eq!(browser_steps_named(said, &[]),
                Some(("Google Chrome".into(), vec![Step::Key("newtab".into(), 1), Step::Key("address".into(), 1), Step::Type("youtube.com".into()), Step::Key("enter".into(), 1)])), "{said}");
        }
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
        // Regression: opening or searching for a site must never select
        // all. Ctrl+A with the page body focused paints the whole page
        // blue; Ctrl+L (new tab too, proven live) selects only the
        // address bar's own text.
        for said in ["open youtube.com", "search for cats", "open a new tab and open youtube.com", "open a new tab and search for cats"] {
            let steps = b(said).unwrap();
            assert!(!steps.iter().any(|s| matches!(s, Step::Key(k, _) if k == "selectall")), "{said}: {steps:?}");
            assert!(steps.iter().any(|s| matches!(s, Step::Key(k, _) if k == "address")), "{said}: {steps:?}");
        }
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
    fn egyptian_router_words() {
        let b = |s: &str| browser_steps(s, "Google Chrome", &[]);
        let key = |k: &str| Some(vec![Step::Key(k.into(), 1)]);
        let go = |q: &str| Some(vec![Step::Key("address".into(), 1), Step::Type(q.into()), Step::Key("enter".into(), 1)]);
        // وديني/خدني/هاتلي + short site names people actually say
        assert_eq!(b("وديني على يوتيوب"), go("youtube.com"));
        assert_eq!(b("وديني لليوتيوب"), go("youtube.com"));
        assert_eq!(b("خدني على الواتس"), go("web.whatsapp.com"));
        assert_eq!(b("هاتلي الانستا"), go("instagram.com"));
        assert_eq!(b("افتح الفيس"), go("facebook.com"));
        assert_eq!(b("افتح تيكتوك"), go("tiktok.com"));
        // ابحثلي/دورلي/شوفلي: لي stuck to the verb
        assert_eq!(b("ابحثلي عن اسعار الشقق في المعادي"), go("اسعار الشقق في المعادي"));
        assert_eq!(b("دورلي على وصفات كشري"), go("وصفات كشري"));
        assert_eq!(b("شوفلي الطقس بكره"), go("الطقس بكره"));
        assert_eq!(b("روح لواتساب وقوله اني جاي"), Some(vec![Step::Key("address".into(), 1), Step::Type("web.whatsapp.com".into()), Step::Key("enter".into(), 1), Step::Next("قوله اني جاي".into())]));
        assert_eq!(b("هات تاب جديد"), key("newtab"));
        assert_eq!(b("خليها فول سكرين"), key("f"));
        assert_eq!(b("كبر الفيديو"), key("f"));
        assert_eq!(tab_target("روح للتاب بتاع الواتس"), Some("whatsapp".into()));
        assert_eq!(tab_target("افتح تاب اليوتيوب"), Some("youtube".into()));
        // reflexes as Egyptians say them
        let apps: Vec<String> = ["Calculator", "Notes", "Google Chrome"].map(String::from).to_vec();
        let r = |s: &str| reflex(s, &[], &apps);
        assert_eq!(r("الزقها"), Some(Reflex::Do(parse_line("key paste"))));
        assert_eq!(r("اعمل كوبي"), Some(Reflex::Do(parse_line("key copy"))));
        assert_eq!(r("سكرول لتحت"), Some(Reflex::Do(parse_line("scroll down 5"))));
        assert_eq!(r("انزل لتحت"), Some(Reflex::Do(parse_line("scroll down 5"))));
        assert_eq!(r("دوس اسكيب"), Some(Reflex::Do(parse_line("key escape"))));
        assert_eq!(r("اعمل سيف"), Some(Reflex::Do(parse_line("key save"))));
        assert_eq!(r("اختار الكل"), Some(Reflex::Do(parse_line("key selectall"))));
        assert_eq!(r("معلش افتح الحاسبة"), Some(Reflex::Open("Calculator".into())));
        assert_eq!(r("هات النوتس"), Some(Reflex::Open("Notes".into())));
        assert_eq!(r("افتحلي الآلة الحاسبة"), Some(Reflex::Open("Calculator".into())));
        assert_eq!(r("ايه اللي على الشاشة؟"), Some(Reflex::Do(Step::Tell)));
        assert_eq!(r("شايف ايه"), Some(Reflex::Do(Step::Tell)));
        // safety: Egyptian money/order/app words ask first; look-alikes do not
        for s in ["ابعت الفلوس لمسعود", "ودي فلوس لاخويا", "حولي الفلوس", "ادفعلي الفاتورة", "اشتريلي ده", "اكد الطلب", "الغي الحجز", "شيل التطبيق ده", "امسح البرنامج", "متحفظش", "ارمي الملف ده", "فرمت الهارد", "فضي الزبالة"] {
            assert!(risky(s), "{s}");
        }
        for s in ["وديني على يوتيوب", "امشي حول البيت", "حول الصورة لابيض واسود", "افتح الفيس", "اكتب قصة عن قطة"] {
            assert!(!risky(s), "{s}");
        }
        assert!(ends("قفل البرنامج") && wants_to_end("اخرج بره") && wants_to_end("اقفلها"));
        for s in ["طبعا", "نفذ", "تمام كده", "ايوه اعملها"] { assert!(yes(s), "{s}"); }
        for s in ["مش دلوقتي", "سيبك", "استنى شوية", "لا بلاش"] { assert!(no(s), "{s}"); }
        // steps split on وبعدين/بعدين/وبعد كده, typed words stay together
        assert_eq!(steps_in("افتح النوتس وبعدين اكتب قائمة التسوق"), ["افتح النوتس", "اكتب قائمة التسوق"]);
        assert_eq!(steps_in("روح ليوتيوب، وبعد كده كبر الشاشة"), ["روح ليوتيوب", "كبر الشاشة"]);
        assert_eq!(steps_in("افتح الحاسبة بعدين دوس سبعة"), ["افتح الحاسبة", "دوس سبعة"]);
        assert_eq!(steps_in("اكتب مرحبا، ثم افتح يوتيوب"), ["اكتب مرحبا", "افتح يوتيوب"]);
    }

    fn turkish_safety_words() {
        // normalization: Turkish I/ı and İ/i, diacritics folded for matching
        assert_eq!(normalize_turkish("IŞIK İPTAL AÇIK"), "isik iptal acik");
        assert_eq!(lower_tr("Iİ"), "ıi");
        assert_eq!(plain_words("Mesut'a gönder"), " mesut a gonder ");
        assert_eq!(plain_words("Don't Save"), " dont save ");
        for s in ["sil bunu", "dosyayı silin", "Mesut'a gönder", "gönderin", "öde", "ödemeyi yap", "satın al", "siparişi onayla", "onayla", "kapat", "çıkış yap", "oturumu kapat", "yeniden başlat", "bilgisayarı kapat", "kaydetme", "çöpü boşalt", "uygulamayı kaldır", "yayınla", "fabrika ayarlarına dön", "aboneliği iptal et"] {
            assert!(risky(s), "{s}");
        }
        for s in ["kaydet", "YouTube'u aç", "silgi nerede", "durum nedir", "gece oldu", "ödevimi aç", "kedi hakkında hikaye yaz", "ana ekrana geç"] {
            assert!(!risky(s), "{s}");
        }
        assert!(ends("Kapat") && ends("Çık") && ends("çıkış yap") && ends("oturumu kapat") && !ends("Kaydet") && !ends("Aç"));
        assert!(wants_to_end("bu sekmeyi kapat") && wants_to_end("çıkış yap") && !wants_to_end("ana ekrana geç"));
        for s in ["evet", "Evet, gönder", "tamam", "olur", "onaylıyorum", "gönder", "sil"] {
            assert!(yes(s), "{s}");
        }
        assert!(!yes("yarın"));
        for s in ["hayır", "dur", "Dur!", "iptal", "iptal et", "vazgeç", "yapma", "gönderme", "olmaz", "bekle"] {
            assert!(no(s), "{s}");
        }
        assert!(!no("devam et"));
    }
    #[test]
    fn turkish_router() {
        let b = |s: &str| browser_steps(s, "Google Chrome", &[]);
        let key = |k: &str| Some(vec![Step::Key(k.into(), 1)]);
        let go = |q: &str| Some(vec![Step::Key("address".into(), 1), Step::Type(q.into()), Step::Key("enter".into(), 1)]);
        // the asked-for commands, whole and split into steps
        assert_eq!(steps_in("Chrome'da yeni sekme aç ve YouTube'u aç"), ["Chrome'da yeni sekme aç", "YouTube'u aç"]);
        assert_eq!(b("Chrome'da yeni sekme aç ve YouTube'u aç"),
            Some(vec![Step::Key("newtab".into(), 1), Step::Key("address".into(), 1), Step::Type("youtube.com".into()), Step::Key("enter".into(), 1)]));
        assert_eq!(b("yeni sekme aç"), key("newtab"));
        assert_eq!(b("YouTube'u aç"), go("youtube.com"));
        assert_eq!(b("sekmeler arasında geçiş yap"), key("nexttab"));
        assert_eq!(b("sonraki sekme"), key("nexttab"));
        assert_eq!(b("önceki sekme"), key("prevtab"));
        assert_eq!(b("üçüncü sekme"), key("tab3"));
        assert_eq!(steps_in("mavi Chromium tarayıcısına geç, WhatsApp'a git ve Mesut'a kedi hakkında kısa bir hikaye gönder"),
            ["mavi Chromium tarayıcısına geç", "WhatsApp'a git", "Mesut'a kedi hakkında kısa bir hikaye gönder"]);
        assert_eq!(b("WhatsApp'a git"), go("web.whatsapp.com"));
        assert_eq!(b("WhatsApp'a git ve Mesut'a kedi hakkında kısa bir hikaye gönder"),
            Some(vec![Step::Key("address".into(), 1), Step::Type("web.whatsapp.com".into()), Step::Key("enter".into(), 1),
                Step::Next("Mesut a kedi hakkında kısa bir hikaye gönder".into())]));
        assert_eq!(turkish_send("Mesut'a kedi hakkında kısa bir hikaye gönder"),
            Some(("Mesut".into(), "a short story about a cat in Turkish".into())));
        assert_eq!(b("ana ekrana geç"), None, "not a page: the reflex does it");
        assert_eq!(b("mavi Chromium tarayıcısına geç"), None, "the browser itself, not a page");
        assert_eq!(b("hesap makinesini aç"), None, "an app, not a page");
        assert_eq!(b("bir video aç"), None, "a thing on the page, not a page");
        assert_eq!(b("kedi videoları ara"), go("kedi videoları"));
        assert_eq!(b("google'da hava durumu ara"), go("hava durumu"));
        assert_eq!(b("example sitesini aç"), go("example.com"));
        assert_eq!(b("videoyu tam ekran yap"), key("f"));
        assert_eq!(b("tam ekrandan çık"), key("escape"));
        assert_eq!(browser_steps("YouTube'u aç", "Calculator", &[]), None);
        // the tab that is already open, by name, then a video on it
        assert_eq!(steps_in("Açık olan YouTube sekmesine git ve bir video aç"),
            ["Açık olan YouTube sekmesine git", "bir video aç"]);
        assert_eq!(tab_target("Açık olan YouTube sekmesine git ve bir video aç"), Some("youtube".into()));
        assert_eq!(tab_target("YouTube sekmesini aç"), Some("youtube".into()));
        assert_eq!(tab_target("yeni sekme aç"), None);
        assert_eq!(tab_target("üçüncü sekme"), None);
        let tabs = vec![Row { role: "tab", name: "YouTube".into(), ..Default::default() }];
        assert_eq!(browser_steps("Açık olan YouTube sekmesine git ve bir video aç", "Chromium", &tabs),
            Some(vec![Step::Click(How::Click, To::Row(1)), Step::Next("click a video".into())]));
        // one sentence that is not two steps
        assert_eq!(steps_in("Mesut'a kedi ve köpek hakkında hikaye gönder"), ["Mesut'a kedi ve köpek hakkında hikaye gönder"]);
        let apps: Vec<String> = ["Calculator", "Spotify", "Google Chrome", "Chromium", "WhatsApp"].map(String::from).to_vec();
        let r = |s: &str| reflex(s, &[], &apps);
        assert_eq!(r("ana ekrana geç"), Some(Reflex::Do(Step::Key("desktop".into(), 1))));
        assert_eq!(r("masaüstüne dön"), Some(Reflex::Do(Step::Key("desktop".into(), 1))));
        assert_eq!(shortcut("desktop", Platform::Mac), "cmd+f3");
        assert_eq!(shortcut("desktop", Platform::Linux), "win+d");
        assert_eq!(r("mavi Chromium tarayıcısına geç"), Some(Reflex::Open("Chromium".into())));
        assert_eq!(r("mavi tarayıcıya geç"), Some(Reflex::Open("Chromium".into())));
        assert_eq!(r("Chrome'da yeni sekme aç"), Some(Reflex::Open("Google Chrome".into())));
        assert_eq!(r("hesap makinesini aç"), Some(Reflex::Open("Calculator".into())));
        assert_eq!(r("Spotify'ı aç"), Some(Reflex::Open("Spotify".into())));
        assert_eq!(r("yeni sekme aç"), Some(Reflex::Do(Step::Key("newtab".into(), 1))));
        assert_eq!(r("bu sekmeyi kapat"), Some(Reflex::Do(Step::Key("closetab".into(), 1))));
        assert_eq!(r("kaydet"), Some(Reflex::Do(Step::Key("save".into(), 1))));
        assert_eq!(r("kopyala"), Some(Reflex::Do(Step::Key("copy".into(), 1))));
        assert_eq!(r("bir video aç"), Some(Reflex::Do(Step::Next("click a video".into()))));
        assert_eq!(r("her şeyi sil"), Some(Reflex::Empty));
        // as speech often hears it, without the diacritics
        assert_eq!(b("chrome da yeni sekme ac ve youtube u ac"),
            Some(vec![Step::Key("newtab".into(), 1), Step::Key("address".into(), 1), Step::Type("youtube.com".into()), Step::Key("enter".into(), 1)]));
        assert_eq!(b("sekmeler arasinda gecis yap"), key("nexttab"));
        assert_eq!(r("ana ekrana gec"), Some(Reflex::Do(Step::Key("desktop".into(), 1))));
        assert_eq!(tab_target("acik olan youtube sekmesine git ve bir video ac"), Some("youtube".into()));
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
