//! Real-desktop check for the Windows host and the installed Swooplet app.
//!
//! `windows_try host <out>`: drives Notepad directly through the host (open,
//! type, menu entry, window moves, drag, scroll, screenshot) and verifies each
//! result through UI Automation.
//! `windows_try app <Swooplet.exe> <appdata dir> <out>`: starts Swooplet with
//! the model, types commands into its popup and verifies them through UI
//! Automation.
#[path = "../src/host/windows.rs"]
mod host;

use host::Core;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use swooplet_brain::run::{Act, Spot};
use swooplet_brain::words::{How, Row};

struct Report {
    path: PathBuf,
    bad: usize,
}
impl Report {
    fn new(dir: &Path) -> Self {
        let _ = fs::create_dir_all(dir);
        let path = dir.join("report.md");
        let _ = fs::write(&path, "");
        Report { path, bad: 0 }
    }
    fn ok(&self, name: &str, detail: &str) {
        println!("ok    {name}: {detail}");
        if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&self.path) {
            let _ = writeln!(f, "- works: {name}{}", if detail.is_empty() { String::new() } else { format!(" ({detail})") });
        }
    }
    fn fail(&mut self, name: &str, detail: &str) {
        self.bad += 1;
        println!("FAIL  {name}: {detail}");
        if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&self.path) {
            let _ = writeln!(f, "- **does not work yet:** {name}: {detail}");
        }
    }
    fn check(&mut self, name: &str, good: bool, detail: &str) {
        if good { self.ok(name, detail) } else { self.fail(name, detail) }
    }
}

fn sleep_ms(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}
fn find_window(core: &Core, needles: &[&str]) -> Option<(isize, String, String)> {
    core.windows().into_iter().find(|(_, title, exe)| {
        let (t, e) = (title.to_lowercase(), exe.to_lowercase());
        needles.iter().any(|n| t.contains(n) || e.contains(n))
    })
}
fn wait_window(core: &Core, needles: &[&str], ms: u64) -> Option<(isize, String, String)> {
    let until = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < until {
        if let Some(w) = find_window(core, needles) {
            return Some(w);
        }
        sleep_ms(200);
    }
    None
}
fn field_value(core: &Core, hwnd: isize) -> String {
    let Some(s) = core.window_screen(hwnd) else { return String::new() };
    s.items
        .iter()
        .filter(|i| i.role.ends_with("field"))
        .map(|i| i.value.clone())
        .collect::<Vec<_>>()
        .join("\n")
}
fn field_row(core: &Core, hwnd: isize) -> Option<Row> {
    let s = core.window_screen(hwnd)?;
    s.items
        .iter()
        .find(|i| i.role.ends_with("field"))
        .map(|i| Row { id: i.id, role: i.role, name: i.name.clone(), value: i.value.clone(), same: 0 })
}
fn screen_dump(core: &Core, hwnd: isize) -> String {
    let Some(s) = core.window_screen(hwnd) else { return "no window".into() };
    let items: Vec<String> = s.items.iter().take(40).map(|i| format!("{}:{}={}", i.role, i.name, i.value.chars().take(60).collect::<String>())).collect();
    format!("app={} title={} menus={} items=[{}]", s.app, s.title, s.menus.len(), items.join(" | "))
}
fn base64_decode(s: &str) -> Vec<u8> {
    let table = |c: u8| -> Option<u8> {
        match c {
            b'A'..=b'Z' => Some(c - b'A'),
            b'a'..=b'z' => Some(c - b'a' + 26),
            b'0'..=b'9' => Some(c - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let mut out = Vec::new();
    let mut acc = 0u32;
    let mut bits = 0u32;
    for b in s.bytes() {
        if b == b'=' {
            break;
        }
        let Some(v) = table(b) else { continue };
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}
fn save_screenshot(core: &Core, out: &Path, name: &str, own: &[swooplet_brain::run::Rect]) -> Result<usize, String> {
    let b64 = core.shot(None, 1280, 720, own)?;
    let bytes = base64_decode(&b64);
    fs::write(out.join(name), &bytes).map_err(|e| e.to_string())?;
    Ok(bytes.len())
}

fn host_tests(out: &Path) -> usize {
    let mut rep = Report::new(out);
    let _ = fs::create_dir_all(out);
    unsafe { std::env::set_var("SWOOPLET_LOG", out.join("host.log")); }
    let core = Core::new();
    sleep_ms(900); // let the Start menu scan finish
    let (vw, vh) = core.view_size();
    rep.check("screen size", vw > 100.0 && vh > 100.0, &format!("{vw}x{vh}"));

    // 1. open Notepad through its Start menu name
    let opened = core.act(&Act::Open("Notepad".into()));
    let note = wait_window(&core, &["notepad"], 12000);
    rep.check("open Notepad (Start menu name)", opened.is_ok() && note.is_some(), &format!("{:?} {:?}", opened.err(), note.as_ref().map(|w| (&w.1, &w.2))));
    let Some((note_hwnd, _, _)) = note else {
        let _ = save_screenshot(&core, out, "host-failed.jpg", &[]);
        return rep.bad;
    };
    sleep_ms(700);
    let scr = core.window_screen(note_hwnd);
    rep.check("UI Automation reads Notepad", scr.as_ref().is_some_and(|s| s.items.iter().any(|i| i.role.ends_with("field"))), &screen_dump(&core, note_hwnd));

    // 2. focus the field and type (including Unicode) with SendInput
    if let Some(row) = field_row(&core, note_hwnd) {
        let _ = core.act(&Act::Click(How::Click, Spot::Row(row)));
    }
    sleep_ms(250);
    let text = "Hello Swooplet 123\nHéllo Wörld, مرحبا 1+1=2 €5";
    let typed = core.act(&Act::Type(text.into(), false));
    sleep_ms(500);
    let got = field_value(&core, note_hwnd);
    rep.check("types every letter into Notepad", typed.is_ok() && got.contains("Hello Swooplet 123") && got.contains("Héllo Wörld, مرحبا 1+1=2 €5"), &format!("err={:?} read={:?}", typed.err(), got.chars().take(120).collect::<String>()));

    // 3. a menu entry: Edit > Time/Date (or whatever the menus call it) inserts the date and time
    let menus = core.window_screen(note_hwnd).map(|s| s.menus).unwrap_or_default();
    if !menus.iter().any(|m| m.to_lowercase().contains("time") || m.to_lowercase().contains("date")) {
        println!("--- Notepad UIA tree ---\n{}", core.dump_tree(note_hwnd));
        println!("--- Notepad menu probe ---\n{}", core.probe_menu(note_hwnd));
        for needle in ["notepad", "calculator", "edge", "explorer"] {
            println!("--- apps matching {needle}: {:?}", core.app_table(needle));
        }
        if let Some((id, name, target)) = core.app_table("notepad").into_iter().find(|e| e.1.to_lowercase().contains("notepad") || e.1.to_lowercase() == "notepad").map(|e| (e.0, e.1, e.3)) {
            println!("--- resolve notepad id {:?} -> {:?}", id, core.resolve_debug(&id));
            println!("--- resolve {name:?} -> {:?}", core.resolve_debug(&name));
            let _ = target;
        }
    }
    let menu = menus.iter().find(|m| {
        let l = m.to_lowercase();
        (l.contains("time") && l.contains("date")) || l.contains("time/date") || l.contains("date/time")
    }).cloned();
    let before = field_value(&core, note_hwnd);
    let menu_res = match &menu {
        Some(m) => core.act(&Act::Menu(m.clone())),
        None => Err("no time/date menu entry found".into()),
    };
    sleep_ms(500);
    let after = field_value(&core, note_hwnd);
    rep.check("uses a menu entry (Edit > Time/Date)", menu.is_some() && menu_res.is_ok() && after != before && after.len() > before.len(), &format!("menu={:?} err={:?} menus={:?}", menu, menu_res.err(), menus.iter().take(20).collect::<Vec<_>>()));

    // 4. move and size the window
    let left_res = core.act(&Act::Window("left".into()));
    sleep_ms(500);
    let left = core.window_rect_of(note_hwnd);
    rep.check("moves the window left", left_res.is_ok() && left.is_some_and(|r| r.x < 60.0 && r.w <= vw * 0.62 && r.h > vh * 0.5), &format!("{:?} {:?}", left_res.err(), left));
    let full_res = core.act(&Act::Window("full".into()));
    sleep_ms(500);
    let full = core.window_rect_of(note_hwnd);
    rep.check("fills the work area", full_res.is_ok() && full.is_some_and(|r| r.w >= vw * 0.9 && r.h >= vh * 0.8), &format!("{:?} {:?}", full_res.err(), full));
    let _ = core.act(&Act::Window("left".into()));
    sleep_ms(400);

    // 5. drag the title bar with a smooth timed drag
    let before_drag = core.window_rect_of(note_hwnd);
    let drag_res = if let Some(r) = before_drag {
        let sx = r.x + r.w / 2.0;
        let sy = r.y + 12.0;
        core.act(&Act::Drag(Spot::At(sx, sy), Spot::At(sx + 110.0, sy + 45.0)))
    } else {
        Err("no window rect".into())
    };
    sleep_ms(500);
    let after_drag = core.window_rect_of(note_hwnd);
    rep.check(
        "drags the window (smooth timed drag)",
        drag_res.is_ok() && before_drag.zip(after_drag).is_some_and(|(a, b)| (b.x - a.x).abs() > 25.0 || (b.y - a.y).abs() > 25.0),
        &format!("err={:?} before={:?} after={:?}", drag_res.err(), before_drag, after_drag),
    );

    // 6. scroll: fill the document with many lines, then wheel and check UIA scroll percent
    if let Some(row) = field_row(&core, note_hwnd) {
        let _ = core.act(&Act::Click(How::Click, Spot::Row(row)));
        let _ = core.act(&Act::Key("ctrl+a".into(), 1));
        let lines: String = (1..=120).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
        let _ = core.act(&Act::Type(lines, false));
        let _ = core.act(&Act::Key("ctrl+home".into(), 1));
    }
    sleep_ms(500);
    let pct0 = core.scroll_percent_of(note_hwnd);
    let scroll_res = core.act(&Act::Scroll("down".into(), 6));
    sleep_ms(500);
    let pct1 = core.scroll_percent_of(note_hwnd);
    rep.check("scrolls down with the wheel", scroll_res.is_ok() && pct0.zip(pct1).is_some_and(|(a, b)| b > a + 0.01), &format!("err={:?} before={:?} after={:?}", scroll_res.err(), pct0, pct1));
    let top_res = core.act(&Act::Scroll("top".into(), 0));
    sleep_ms(500);
    let pct2 = core.scroll_percent_of(note_hwnd);
    rep.check("scrolls back to the top", top_res.is_ok() && pct2.is_some_and(|p| p < 0.05), &format!("err={:?} top={:?}", top_res.err(), pct2));

    // 7. a picture of the desktop
    match save_screenshot(&core, out, "host-desktop.jpg", &[]) {
        Ok(n) if n > 2000 => rep.ok("screenshots the desktop", &format!("{n} bytes")),
        Ok(n) => rep.fail("screenshots the desktop", &format!("only {n} bytes")),
        Err(e) => rep.fail("screenshots the desktop", &e),
    }
    rep.bad
}

struct AppTest<'a> {
    core: Core,
    exe: &'a str,
    out: &'a Path,
    log: PathBuf,
    child: Option<Child>,
    app_pid: u32,
}
impl<'a> AppTest<'a> {
    fn log_lines(&self) -> Vec<String> {
        fs::read_to_string(&self.log).unwrap_or_default().lines().map(str::to_string).collect()
    }
    fn log_after(&self, n: usize) -> Vec<String> {
        let l = self.log_lines();
        if l.len() > n { l[n..].to_vec() } else { Vec::new() }
    }
    fn own_rects(&self) -> Vec<swooplet_brain::run::Rect> {
        self.core.all_windows().into_iter().filter(|w| w.1 == self.app_pid && !w.2.to_lowercase().contains("cursor")).map(|w| w.3).collect()
    }
    fn shot(&self, name: &str) -> String {
        match save_screenshot(&self.core, self.out, name, &self.own_rects()) {
            Ok(n) => format!("{name} ({n} bytes)"),
            Err(e) => format!("shot failed: {e}"),
        }
    }
    fn pill_window(&self) -> Option<(isize, u32, String, swooplet_brain::run::Rect)> {
        let all = self.core.all_windows();
        all.iter()
            .find(|w| w.1 == self.app_pid && w.2 == "Swooplet")
            .or_else(|| all.iter().find(|w| w.1 == self.app_pid && w.2.contains("Swooplet") && !w.2.contains("answer") && !w.2.to_lowercase().contains("cursor") && !w.2.to_lowercase().contains("settings") && !w.2.to_lowercase().contains("draw")))
            .cloned()
    }
    fn open_popup(&self) -> bool {
        // second instance: forwards --open to the running app, which shows and focuses the pill
        let _ = Command::new(self.exe).arg("--open").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
        sleep_ms(650);
        // make sure the Swooplet pill has the keyboard and its text field is focused
        if let Some((h, _, _, r)) = self.pill_window() {
            self.core.activate_window(h);
            sleep_ms(200);
            let _ = self.core.act(&Act::Click(How::Click, Spot::At(r.x + r.w / 2.0, r.y + r.h / 2.0)));
            sleep_ms(150);
        }
        true
    }
    fn type_command(&self, text: &str) {
        let t = self.core.act(&Act::Type(text.into(), false));
        sleep_ms(200);
        let e = self.core.act(&Act::Key("enter".into(), 1));
        if let Err(err) = t.and(e) {
            println!("      could not type into popup: {err}");
        }
    }
    fn send(&self, text: &str) -> usize {
        let n = self.log_lines().len();
        self.open_popup();
        self.type_command(text);
        for _ in 0..20 {
            sleep_ms(150);
            if self.log_after(n).iter().any(|l| l.starts_with("think:") || l.starts_with("look:") || l.starts_with("done:") || l.starts_with("sorry:") || l.starts_with("answer:")) {
                return n;
            }
        }
        // the popup did not get it the first time: focus it again and retry once
        self.open_popup();
        self.type_command(text);
        n
    }
    /// Waits until the log shows the task ended (done/sorry/answer) after `since`.
    fn wait_end(&self, since: usize, most_ms: u64) -> Vec<String> {
        let until = Instant::now() + Duration::from_millis(most_ms);
        while Instant::now() < until {
            let lines = self.log_after(since);
            if lines.iter().any(|l| l.starts_with("done:") || l.starts_with("sorry:") || l.starts_with("answer:") || l.starts_with("stopped:")) {
                sleep_ms(500);
                return self.log_after(since);
            }
            sleep_ms(250);
        }
        self.log_after(since)
    }
    fn ask(&mut self, rep: &mut Report, name: &str, command: &str, most_ms: u64, mut check: impl FnMut(&AppTest) -> bool) {
        let n = self.send(command);
        let lines = self.wait_end(n, most_ms);
        let ended = lines.iter().any(|l| l.starts_with("done:") || l.starts_with("answer:"));
        let mut good = false;
        let until = Instant::now() + Duration::from_millis(3500);
        while Instant::now() < until {
            if check(self) {
                good = true;
                break;
            }
            sleep_ms(250);
        }
        let tail: Vec<&str> = lines.iter().filter(|l| l.starts_with("think:") || l.starts_with("done:") || l.starts_with("sorry:") || l.starts_with("answer:") || l.starts_with("ask:")).map(String::as_str).rev().take(3).collect();
        let detail = format!("command={command:?} ended={ended} log={:?} shot={}", tail, self.shot(&format!("app-{}.jpg", name.replace(' ', "-"))));
        if good && ended { rep.ok(name, &detail) } else { rep.fail(name, &detail) }
    }
}

fn app_tests(exe: &str, appdata: &str, out: &Path) -> usize {
    let mut rep = Report::new(out);
    let core = Core::new();
    sleep_ms(800);
    let appdata = PathBuf::from(appdata);
    let _ = fs::create_dir_all(&appdata);
    let settings = serde_json::json!({
        "provider": false, "model": "", "senses": "", "engine": "",
        "key": "Ctrl+Alt+Space", "speak": false, "listen": false, "web": false,
        "sounds": false, "update_auto": false, "phone": false, "mem_screen": false,
        "background": false, "careful": true, "practice": false, "agent_cursor": true,
        "language": ""
    });
    if let Err(e) = fs::write(appdata.join("settings.json"), serde_json::to_string_pretty(&settings).unwrap()) {
        rep.fail("writes settings", &e.to_string());
        return rep.bad;
    }
    let log = out.join("app.log");
    let _ = fs::remove_file(&log);
    let child = Command::new(exe)
        .env("SWOOPLET_LOG", &log)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let child = match child {
        Ok(c) => c,
        Err(e) => {
            rep.fail("starts Swooplet", &e.to_string());
            return rep.bad;
        }
    };
    let pid = child.id();
    let mut app = AppTest { core, exe, out, log: log.clone(), child: Some(child), app_pid: pid };
    rep.check("starts Swooplet", true, &format!("pid {pid}"));

    // wait for the model
    let until = Instant::now() + Duration::from_secs(240);
    let mut ready = false;
    let mut why = String::new();
    while Instant::now() < until {
        let l = app.log_lines();
        if l.iter().any(|x| x.contains("model: ready")) {
            ready = true;
            break;
        }
        if let Some(x) = l.iter().find(|x| x.starts_with("model: ") && !x.contains("ready")) {
            why = x.clone();
        }
        if let Some(c) = app.child.as_mut() {
            if let Ok(Some(st)) = c.try_wait() {
                why = format!("Swooplet exited early ({st})");
                break;
            }
        }
        sleep_ms(500);
    }
    let ready_detail = if ready { "model: ready".to_string() } else { format!("{why}; log={:?}", app.log_lines().iter().rev().take(5).collect::<Vec<_>>()) };
    rep.check("model starts in Swooplet", ready, &ready_detail);
    if !ready {
        let _ = app.shot("app-failed.jpg");
        return rep.bad;
    }
    sleep_ms(1500);
    let _ = app.shot("app-start.jpg");

    // 1. Notepad: open, type
    app.ask(&mut rep, "notepad open", "open notepad", 120_000, |t| find_window(&t.core, &["notepad"]).is_some());
    app.ask(&mut rep, "notepad type", "type Hello from Swooplet", 120_000, |t| {
        find_window(&t.core, &["notepad"]).is_some_and(|w| field_value(&t.core, w.0).contains("Hello from Swooplet"))
    });

    // 2. a menu entry in Notepad
    let before_menu = find_window(&app.core, &["notepad"]).map(|w| field_value(&app.core, w.0)).unwrap_or_default();
    app.ask(&mut rep, "menu entry", "use the menu to insert the time and date", 120_000, |t| {
        find_window(&t.core, &["notepad"]).is_some_and(|w| {
            let v = field_value(&t.core, w.0);
            v != before_menu && v.len() > before_menu.len()
        })
    });

    // 3. move the window left
    app.ask(&mut rep, "window left", "put this window on the left side", 120_000, |t| {
        let (vw, _) = t.core.view_size();
        find_window(&t.core, &["notepad"]).and_then(|w| t.core.window_rect_of(w.0)).is_some_and(|r| r.x < 60.0 && r.w <= vw * 0.62)
    });

    // 4. scroll down in a long Notepad document
    if let Some((h, _, _)) = find_window(&app.core, &["notepad"]) {
        app.core.activate_window(h);
        sleep_ms(200);
        if let Some(row) = field_row(&app.core, h) {
            let _ = app.core.act(&Act::Click(How::Click, Spot::Row(row)));
            let _ = app.core.act(&Act::Key("ctrl+a".into(), 1));
            let lines: String = (1..=150).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
            let _ = app.core.act(&Act::Type(lines, false));
            let _ = app.core.act(&Act::Key("ctrl+home".into(), 1));
        }
        sleep_ms(400);
    }
    let pct0 = find_window(&app.core, &["notepad"]).and_then(|w| app.core.scroll_percent_of(w.0));
    app.ask(&mut rep, "scroll down", "scroll down a bit", 120_000, |t| {
        find_window(&t.core, &["notepad"]).and_then(|w| t.core.scroll_percent_of(w.0)).is_some_and(|p| pct0.is_none_or(|a| p > a + 0.01))
    });

    // 5. Calculator: open and work out 7 times 8
    app.ask(&mut rep, "calculator open", "open the calculator", 120_000, |t| {
        find_window(&t.core, &["calculator", "calc.exe", "calculatorapp"]).is_some()
    });
    app.ask(&mut rep, "calculator sum", "press 7, then press times, then press 8, then press equals", 150_000, |t| {
        find_window(&t.core, &["calculator", "calc.exe", "calculatorapp"]).is_some_and(|w| {
            t.core.window_screen(w.0).is_some_and(|s| s.items.iter().any(|i| i.name.contains("56") || i.value.contains("56")))
        })
    });

    // 6. File Explorer
    app.ask(&mut rep, "explorer open", "open file explorer", 120_000, |t| {
        t.core.windows().iter().any(|(_, title, exe)| exe.to_lowercase().contains("explorer.exe") || title.to_lowercase().contains("file explorer"))
    });

    // 7. Microsoft Edge, opening a page
    app.ask(&mut rep, "edge page", "open example.com", 150_000, |t| {
        let edge = t.core.windows().into_iter().find(|(_, title, exe)| exe.to_lowercase().contains("msedge") || title.to_lowercase().contains("microsoft edge"));
        edge.is_some_and(|(h, title, _)| {
            title.to_lowercase().contains("example") || t.core.window_screen(h).is_some_and(|s| s.items.iter().any(|i| i.name.to_lowercase().contains("example domain") || i.value.to_lowercase().contains("example domain")))
        })
    });

    // 8. one 3-step task in Notepad
    if let Some((h, _, _)) = find_window(&app.core, &["notepad"]) {
        app.core.activate_window(h);
        sleep_ms(200);
        if let Some(row) = field_row(&app.core, h) {
            let _ = app.core.act(&Act::Click(How::Click, Spot::Row(row)));
            let _ = app.core.act(&Act::Key("ctrl+a".into(), 1));
            let _ = app.core.act(&Act::Key("delete".into(), 1));
        }
        let _ = app.core.act(&Act::Window("left".into()));
        sleep_ms(300);
    }
    app.ask(&mut rep, "three step task", "open notepad, then type Three steps worked, then put the window on the right", 180_000, |t| {
        let (vw, _) = t.core.view_size();
        let Some((h, _, _)) = find_window(&t.core, &["notepad"]) else { return false };
        let text_ok = field_value(&t.core, h).contains("Three steps worked");
        let rect_ok = t.core.window_rect_of(h).is_some_and(|r| r.x >= vw * 0.45 && r.w <= vw * 0.62);
        text_ok && rect_ok
    });

    let _ = app.shot("app-final.jpg");
    if let Some(mut c) = app.child.take() {
        let _ = c.kill();
    }
    let _ = Command::new("taskkill").args(["/F", "/IM", "llama-server.exe"]).stdout(Stdio::null()).stderr(Stdio::null()).status();
    let _ = Command::new("taskkill").args(["/F", "/IM", "Swooplet.exe"]).stdout(Stdio::null()).stderr(Stdio::null()).status();
    rep.bad
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["host", out] => host_tests(Path::new(out)),
        ["app", exe, appdata, out] => app_tests(exe, appdata, Path::new(out)),
        _ => {
            eprintln!("usage: windows_try host OUT | windows_try app SWOOPLET.EXE APPDATA OUT");
            2
        }
    };
    std::process::exit(if code == 0 { 0 } else { 1 });
}
