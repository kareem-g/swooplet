//! Mac: reads apps through Accessibility, takes pictures with ScreenCaptureKit, and presses, types and scrolls.
//! Buttons are pressed through Accessibility first, so the person's mouse stays where it is.
use accessibility_sys::*;
use core_foundation::array::CFArray;
use core_foundation::base::{CFType, CFTypeRef, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::number::CFNumber;
use core_foundation::string::CFString;
use core_graphics::display::CGDisplay;
use core_graphics::event::{CGEvent, CGEventFlags, CGEventTapLocation, CGEventType, CGMouseButton, EventField, ScrollEventUnit};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use core_graphics::geometry::{CGPoint, CGSize};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, ClassType, MainThreadOnly, define_class};
use objc2_app_kit::{NSApplicationActivationPolicy, NSBitmapImageFileType, NSBitmapImageRep, NSPanel, NSRunningApplication, NSWindow, NSWindowCollectionBehavior, NSWindowStyleMask, NSWorkspace};
use objc2_foundation::{NSArray, NSDictionary, NSNumber};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::process::Command;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};
use swooplet_brain::ears::base64;
use swooplet_brain::run::{Act, Rect, Spot};
use swooplet_brain::words::{How, Item, Platform, Row, Screen};
use tauri::{AppHandle, Manager, WebviewWindow};

// ---------- the popup floats and can be typed in while the other app stays in front ----------

define_class!(
    #[unsafe(super(NSPanel))]
    #[thread_kind = MainThreadOnly]
    #[name = "SwoopletPanel"]
    struct Panel;
    impl Panel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key(&self) -> bool {
            !self.ignoresMouseEvents()
        }
        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main(&self) -> bool {
            false
        }
    }
);
fn ns(w: &WebviewWindow) -> Option<Retained<NSWindow>> {
    let p = w.ns_window().ok()? as *mut NSWindow;
    unsafe { Retained::retain(p) }
}
pub fn float(w: &WebviewWindow) {
    let Some(n) = ns(w) else { return };
    // the window becomes a panel: a panel takes the keyboard without bringing this app to the front
    unsafe { objc2::ffi::object_setClass(Retained::as_ptr(&n) as *mut AnyObject, Panel::class()) };
    n.setStyleMask(n.styleMask() | NSWindowStyleMask::NonactivatingPanel);
    n.setLevel(25); // above the Dock and the menu bar
    n.setHidesOnDeactivate(false);
    n.setCollectionBehavior(NSWindowCollectionBehavior::CanJoinAllSpaces | NSWindowCollectionBehavior::FullScreenAuxiliary | NSWindowCollectionBehavior::Stationary | NSWindowCollectionBehavior::IgnoresCycle);
}
/// Shows a window without bringing this app to the front. `key`: what is typed goes to it.
pub fn show(w: &WebviewWindow, key: bool) {
    let x = w.clone();
    let _ = w.run_on_main_thread(move || {
        if let Some(n) = ns(&x) {
            n.orderFrontRegardless();
            if key {
                n.makeKeyWindow();
            }
        }
    });
}
/// Gives the keyboard back to the app in front, and keeps the popup visible.
fn give_back_keyboard(app: &AppHandle) {
    let (tx, rx) = channel();
    let a = app.clone();
    let _ = app.run_on_main_thread(move || {
        let mut had = false;
        for name in ["pill", "card"] {
            if let Some(n) = a.get_webview_window(name).and_then(|w| ns(&w)).filter(|n| n.isKeyWindow()) {
                n.orderOut(None);
                n.orderFrontRegardless();
                had = true;
            }
        }
        let _ = tx.send(had);
    });
    if rx.recv_timeout(Duration::from_millis(500)).unwrap_or(false) {
        std::thread::sleep(Duration::from_millis(25));
    }
}

// ---------- Accessibility ----------

#[derive(Clone)]
struct El(CFType);
impl El {
    fn raw(&self) -> AXUIElementRef {
        self.0.as_CFTypeRef() as AXUIElementRef
    }
    fn app(pid: i32) -> El {
        let e = unsafe { El(CFType::wrap_under_create_rule(AXUIElementCreateApplication(pid) as CFTypeRef)) };
        unsafe { AXUIElementSetMessagingTimeout(e.raw(), 0.4) };
        e
    }
    fn get(&self, name: &str) -> Option<CFType> {
        let mut v: CFTypeRef = std::ptr::null();
        let r = unsafe { AXUIElementCopyAttributeValue(self.raw(), CFString::new(name).as_concrete_TypeRef(), &mut v) };
        (r == kAXErrorSuccess && !v.is_null()).then(|| unsafe { CFType::wrap_under_create_rule(v) })
    }
    /// Several values in one question, which is much faster.
    fn many(&self, names: &CFArray<CFString>) -> Vec<Option<CFType>> {
        let mut v = std::ptr::null();
        if unsafe { AXUIElementCopyMultipleAttributeValues(self.raw(), names.as_concrete_TypeRef(), 0, &mut v) } != kAXErrorSuccess || v.is_null() {
            return vec![];
        }
        let a: CFArray<CFType> = unsafe { CFArray::wrap_under_create_rule(v) };
        // a missing value comes as an AXValue that holds an error
        a.iter().map(|x| Some(x.clone()).filter(|x| !(x.type_of() == unsafe { AXValueGetTypeID() } && unsafe { AXValueGetType(x.as_CFTypeRef() as AXValueRef) } == kAXValueTypeAXError))).collect()
    }
    fn el(&self, name: &str) -> Option<El> {
        self.get(name).filter(|v| v.type_of() == unsafe { AXUIElementGetTypeID() }).map(El)
    }
    fn els(&self, name: &str) -> Vec<El> {
        self.get(name).map(|v| els(&v)).unwrap_or_default()
    }
    fn text(&self, name: &str) -> String {
        self.get(name).map(|v| text(&v)).unwrap_or_default()
    }
    fn rect(&self) -> Option<Rect> {
        rect(&self.get("AXPosition")?, &self.get("AXSize")?)
    }
    fn set(&self, name: &str, v: &CFType) -> bool {
        unsafe { AXUIElementSetAttributeValue(self.raw(), CFString::new(name).as_concrete_TypeRef(), v.as_CFTypeRef()) == kAXErrorSuccess }
    }
    fn can_set(&self, name: &str) -> bool {
        let mut b = 0;
        unsafe { AXUIElementIsAttributeSettable(self.raw(), CFString::new(name).as_concrete_TypeRef(), &mut b) == kAXErrorSuccess && b != 0 }
    }
    fn can(&self, action: &str) -> bool {
        let mut v = std::ptr::null();
        if unsafe { AXUIElementCopyActionNames(self.raw(), &mut v) } != kAXErrorSuccess || v.is_null() {
            return false;
        }
        let a: CFArray<CFString> = unsafe { CFArray::wrap_under_create_rule(v) };
        a.iter().any(|x| *x == action)
    }
    fn do_it(&self, action: &str) -> bool {
        let r = unsafe { AXUIElementPerformAction(self.raw(), CFString::new(action).as_concrete_TypeRef()) };
        // an app that opens a menu or a dialog often answers too late, although it did it
        r == kAXErrorSuccess || r == kAXErrorCannotComplete
    }
}
fn els(v: &CFType) -> Vec<El> {
    if v.type_of() != CFArray::<CFType>::type_id() {
        return vec![];
    }
    let a: CFArray<CFType> = unsafe { CFArray::wrap_under_get_rule(v.as_CFTypeRef() as _) };
    a.iter().filter(|x| x.type_of() == unsafe { AXUIElementGetTypeID() }).map(|x| El(x.clone())).collect()
}
fn text(v: &CFType) -> String {
    if let Some(s) = v.downcast::<CFString>() {
        return s.to_string();
    }
    if let Some(n) = number(v) {
        return if n.fract() == 0.0 { format!("{n:.0}") } else { format!("{n:.2}") };
    }
    String::new()
}
fn number(v: &CFType) -> Option<f64> {
    v.downcast::<CFNumber>().and_then(|n| n.to_f64()).or_else(|| v.downcast::<CFBoolean>().map(|b| bool::from(b) as u8 as f64))
}
fn rect(p: &CFType, s: &CFType) -> Option<Rect> {
    let (mut a, mut b) = (CGPoint::new(0.0, 0.0), CGSize::new(0.0, 0.0));
    let ok = unsafe { AXValueGetValue(p.as_CFTypeRef() as AXValueRef, kAXValueTypeCGPoint, &mut a as *mut _ as _) && AXValueGetValue(s.as_CFTypeRef() as AXValueRef, kAXValueTypeCGSize, &mut b as *mut _ as _) };
    ok.then_some(Rect { x: a.x, y: a.y, w: b.width, h: b.height })
}
fn point_value(x: f64, y: f64) -> CFType {
    let p = CGPoint::new(x, y);
    unsafe { CFType::wrap_under_create_rule(AXValueCreate(kAXValueTypeCGPoint, &p as *const _ as _) as CFTypeRef) }
}
fn size_value(w: f64, h: f64) -> CFType {
    let s = CGSize::new(w, h);
    unsafe { CFType::wrap_under_create_rule(AXValueCreate(kAXValueTypeCGSize, &s as *const _ as _) as CFTypeRef) }
}

const ASK: [&str; 13] = ["AXRole", "AXSubrole", "AXTitle", "AXDescription", "AXValue", "AXPosition", "AXSize", "AXChildren", "AXPlaceholderValue", "AXHelp", "AXEnabled", "AXMinValue", "AXMaxValue"];

struct Found {
    items: Vec<Item>,
    places: Vec<(El, Rect)>,
}
/// Reads one window from top to bottom, in the same words as in training.
fn read_window(window: &El, until: Instant) -> Found {
    let names = CFArray::from_CFTypes(&ASK.map(CFString::new));
    let view = window.rect().unwrap_or(Rect { x: 0.0, y: 0.0, w: 1e5, h: 1e5 });
    let mut f = Found { items: vec![], places: vec![] };
    walk(window, &names, &view, 0, "", until, &mut f);
    f
}
fn walk(e: &El, names: &CFArray<CFString>, view: &Rect, deep: u32, inside: &str, until: Instant, f: &mut Found) {
    if deep > 45 || f.items.len() > 260 || Instant::now() > until {
        return;
    }
    let v = e.many(names);
    if v.len() < ASK.len() {
        return;
    }
    let t = |i: usize| v[i].as_ref().map(text).unwrap_or_default();
    let (role, sub) = (t(0), t(1));
    let r = v[5].as_ref().zip(v[6].as_ref()).and_then(|(p, s)| rect(p, s));
    // what is scrolled away or has no size is not on the screen
    if let Some(r) = &r {
        if role != "AXWindow" && role != "AXApplication" && (r.w < 1.0 || r.h < 1.0 || !r.touches(view)) && !matches!(role.as_str(), "AXGroup" | "AXOutline" | "AXList" | "AXTable" | "AXWebArea") {
            return;
        }
    }
    let on = v[10].as_ref().and_then(number) != Some(0.0);
    let named = |list: &[usize]| list.iter().map(|&i| t(i)).find(|s| !s.trim().is_empty()).unwrap_or_default();
    let state = || match v[4].as_ref().and_then(number) {
        Some(n) if n > 0.0 => "on".to_string(),
        Some(_) => "off".to_string(),
        None => String::new(),
    };
    let mut kind: &'static str = "";
    let (mut name, mut value) = (String::new(), String::new());
    match role.as_str() {
        "AXButton" => (kind, name) = (if sub == "AXTabButton" { "tab" } else { "button" }, named(&[2, 3, 9])),
        "AXDisclosureTriangle" => (kind, name) = ("button", named(&[2, 3, 9])),
        "AXMenuButton" | "AXPopUpButton" => (kind, name, value) = ("dropdown", named(&[2, 3, 9, 4]), t(4)),
        "AXRadioButton" => (kind, name) = (if sub == "AXTabButton" || inside == "AXTabGroup" { "tab" } else { "item" }, named(&[2, 3, 9])),
        "AXCheckBox" | "AXSwitch" => (kind, name, value) = ("checkbox", named(&[2, 3, 9]), state()),
        "AXLink" => (kind, name) = ("link", named(&[2, 3, 9, 4])),
        "AXTextField" | "AXTextArea" | "AXComboBox" => {
            kind = if sub == "AXSecureTextField" { "password field" } else if sub == "AXSearchField" { "search field" } else { "field" };
            name = named(&[2, 3, 8, 9]);
            let secret = sub == "AXSecureTextField"; // passwords are never read
            value = if secret { String::new() } else { Some(t(4)).filter(|s| !s.trim().is_empty()).unwrap_or("empty".into()) };
            if name.is_empty() {
                name = e.el("AXTitleUIElement").map(|l| l.text("AXValue")).filter(|s| !s.is_empty()).unwrap_or(if secret { "Password" } else if role == "AXTextArea" { "Text" } else { "Field" }.into());
            }
        }
        "AXSlider" => {
            (kind, name) = ("slider", named(&[2, 3, 9]));
            if let (Some(n), Some(a), Some(b)) = (v[4].as_ref().and_then(number), v[11].as_ref().and_then(number), v[12].as_ref().and_then(number)) {
                value = format!("{:.0}", if b > a { (n - a) / (b - a) * 100.0 } else { n });
            }
        }
        "AXMenuItem" => (kind, name) = ("menu item", named(&[2, 3])),
        "AXImage" => (kind, name) = ("icon", named(&[2, 3])),
        "AXStaticText" | "AXHeading" => (kind, name) = ("text", named(&[4, 2, 3])),
        "AXRow" | "AXCell" => (kind, name) = ("item", named(&[2, 3])),
        "AXScrollBar" | "AXSplitter" | "AXMenuBar" | "AXGrowArea" | "AXValueIndicator" | "AXMenu" if inside != "AXWindow" && role != "AXMenu" => return,
        _ => {}
    }
    let mut kids = v[7].as_ref().map(els).unwrap_or_default();
    if kind == "item" && name.is_empty() {
        name = first_text(e, names, 0).unwrap_or_default();
    }
    if matches!(role.as_str(), "AXTable" | "AXOutline" | "AXList") && kids.len() > 40 {
        let seen = [e.els("AXVisibleRows"), e.els("AXVisibleChildren")].into_iter().find(|k| !k.is_empty());
        kids = seen.unwrap_or_else(|| kids.into_iter().take(400).collect());
    }
    if !kind.is_empty() && !name.trim().is_empty() && on {
        if let Some(r) = r {
            f.places.push((e.clone(), r));
            f.items.push(Item { id: f.places.len() as u64, role: kind, name, value });
        }
    }
    // the words inside a button, link or row are already its name
    if matches!(kind, "button" | "link" | "tab" | "text" | "checkbox" | "dropdown" | "slider" | "menu item") || kind.ends_with("field") {
        return;
    }
    let simple_row = role == "AXRow" || (kind == "item" && role != "AXRow");
    for k in &kids {
        let before = f.items.len();
        walk(k, names, view, deep + 1, &role, until, f);
        if simple_row {
            // in a row, keep what can be pressed and leave out its plain words
            let mut i = before;
            while i < f.items.len() {
                if matches!(f.items[i].role, "text" | "item" | "icon") { f.items.remove(i); } else { i += 1 }
            }
        }
    }
}
fn first_text(e: &El, names: &CFArray<CFString>, deep: u32) -> Option<String> {
    for k in e.els("AXChildren").iter().take(8) {
        let v = k.many(names);
        if v.len() < ASK.len() {
            continue;
        }
        let t = |i: usize| v[i].as_ref().map(text).unwrap_or_default();
        let own = if matches!(t(0).as_str(), "AXStaticText" | "AXTextField") { [4, 2, 3].map(t) } else { [2, 3, 9].map(|i| if t(0) == "AXImage" { String::new() } else { t(i) }) };
        if let Some(s) = own.into_iter().find(|s| !s.trim().is_empty()) {
            return Some(s);
        }
        if let Some(s) = (deep < 5).then(|| first_text(k, names, deep + 1)).flatten() {
            return Some(s);
        }
    }
    None
}

/// The app in front; while Swooplet's settings are open, the app before it.
fn front() -> Option<Retained<NSRunningApplication>> {
    let w = NSWorkspace::sharedWorkspace();
    w.frontmostApplication().filter(|a| a.processIdentifier() != std::process::id() as i32).or_else(|| w.menuBarOwningApplication())
}
fn window_of(app: &El) -> Option<El> {
    app.el("AXFocusedWindow").or_else(|| app.el("AXMainWindow")).or_else(|| app.els("AXWindows").into_iter().next())
}
fn menu_items(app: &El, until: Instant) -> Vec<(String, El)> {
    let mut all = vec![];
    let Some(bar) = app.el("AXMenuBar") else { return all };
    for top in bar.els("AXChildren").into_iter().skip(1) {
        let title = top.text("AXTitle");
        for item in top.els("AXChildren").first().map(|m| m.els("AXChildren")).unwrap_or_default() {
            if Instant::now() > until {
                return all;
            }
            let name = item.text("AXTitle");
            if !name.is_empty() && item.get("AXEnabled").as_ref().and_then(number) != Some(0.0) {
                all.push((format!("{title} > {name}"), item));
            }
        }
    }
    all
}
fn installed() -> Vec<String> {
    let home = std::env::var("HOME").unwrap_or_default();
    let mut all: Vec<String> = ["/Applications", "/System/Applications", "/System/Applications/Utilities", "/Applications/Utilities", &format!("{home}/Applications")]
        .iter()
        .filter_map(|d| std::fs::read_dir(d).ok())
        .flat_map(|d| d.flatten().filter_map(|e| e.file_name().to_string_lossy().strip_suffix(".app").map(str::to_string)))
        .collect();
    all.sort();
    all.dedup();
    all
}

// ---------- keyboard and mouse ----------

thread_local! {
    /// Working beside the person: the app that gets the keys and clicks, and its window. Their own mouse and keyboard stay free.
    static TO: Cell<Option<(i32, i64)>> = const { Cell::new(None) };
}
fn post(e: &CGEvent) {
    match TO.get() {
        Some((pid, _)) => e.post_to_pid(pid),
        None => e.post(CGEventTapLocation::HID),
    }
}
/// The number of the topmost normal window of an app, which clicks sent to it need.
fn window_number(pid: i32) -> i64 {
    use core_foundation::dictionary::CFDictionary;
    use core_graphics::window::*;
    let Some(all) = copy_window_info(kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements, kCGNullWindowID) else { return 0 };
    let all: CFArray<CFDictionary<CFString, CFType>> = unsafe { CFArray::wrap_under_get_rule(all.as_concrete_TypeRef()) };
    let of = |d: &CFDictionary<CFString, CFType>, k| d.find(unsafe { CFString::wrap_under_get_rule(k) }).and_then(|v| v.downcast::<CFNumber>()).and_then(|n| n.to_i64());
    unsafe { all.iter().find(|d| of(d, kCGWindowOwnerPID) == Some(pid as i64) && of(d, kCGWindowLayer) == Some(0)).and_then(|d| of(&d, kCGWindowNumber)).unwrap_or(0) }
}

fn source() -> Result<CGEventSource, String> {
    CGEventSource::new(CGEventSourceStateID::HIDSystemState).map_err(|_| "The keyboard is not reachable".to_string())
}
fn code(key: &str) -> Option<u16> {
    Some(match key {
        "a" => 0, "s" => 1, "d" => 2, "f" => 3, "h" => 4, "g" => 5, "z" => 6, "x" => 7, "c" => 8, "v" => 9, "b" => 11, "q" => 12, "w" => 13, "e" => 14, "r" => 15, "y" => 16, "t" => 17,
        "1" => 18, "2" => 19, "3" => 20, "4" => 21, "6" => 22, "5" => 23, "=" | "plus" => 24, "9" => 25, "7" => 26, "-" | "minus" => 27, "8" => 28, "0" => 29, "]" => 30, "o" => 31, "u" => 32, "[" => 33, "i" => 34, "p" => 35,
        "enter" => 36, "l" => 37, "j" => 38, "'" => 39, "k" => 40, ";" => 41, "\\" => 42, "," => 43, "/" => 44, "n" => 45, "m" => 46, "." => 47, "tab" => 48, "space" => 49, "`" => 50, "delete" | "backspace" => 51, "escape" => 53,
        "f1" => 122, "f2" => 120, "f3" => 99, "f4" => 118, "f5" => 96, "f6" => 97, "f7" => 98, "f8" => 100, "f9" => 101, "f10" => 109, "f11" => 103, "f12" => 111,
        "home" => 115, "pageup" => 116, "forwarddelete" | "del" => 117, "end" => 119, "pagedown" => 121, "left" => 123, "right" => 124, "down" => 125, "up" => 126,
        _ => return None,
    })
}
/// The select-all chord, however it was spelled on its way here.
fn is_select_all(k: &str) -> bool {
    matches!(k.trim().to_lowercase().replace(' ', "").as_str(), "cmd+a" | "ctrl+a" | "command+a" | "control+a" | "selectall")
}
fn press(keys: &str) -> Result<(), String> {
    let mut flags = CGEventFlags::empty();
    let mut main = "";
    for k in keys.split('+') {
        match k {
            "cmd" => flags |= CGEventFlags::CGEventFlagCommand,
            "ctrl" => flags |= CGEventFlags::CGEventFlagControl,
            "alt" => flags |= CGEventFlags::CGEventFlagAlternate,
            "shift" => flags |= CGEventFlags::CGEventFlagShift,
            k => main = k,
        }
    }
    let code = code(main).ok_or_else(|| format!("I don't know the key {keys}"))?;
    for down in [true, false] {
        let e = CGEvent::new_keyboard_event(source()?, code, down).map_err(|_| "The keyboard is not reachable")?;
        e.set_flags(flags);
        post(&e);
        std::thread::sleep(Duration::from_millis(4));
    }
    Ok(())
}
/// Types any letters in any language, a few at a time.
/// `by`: how many letters at once. Apps without a text field, such as the calculator, only take the first letter of each piece.
fn type_text(t: &str, soft: bool, by: usize) -> Result<(), String> {
    for (i, line) in t.split('\n').enumerate() {
        if i > 0 {
            press(if soft { "shift+enter" } else { "enter" })?;
        }
        for part in line.chars().collect::<Vec<_>>().chunks(by) {
            let s: String = part.iter().collect();
            for down in [true, false] {
                let e = CGEvent::new_keyboard_event(source()?, 0, down).map_err(|_| "The keyboard is not reachable")?;
                e.set_string(&s);
                e.set_flags(CGEventFlags::empty());
                post(&e);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    Ok(())
}
fn mouse(kind: CGEventType, x: f64, y: f64, button: CGMouseButton, clicks: i64) -> Result<(), String> {
    let e = CGEvent::new_mouse_event(source()?, kind, CGPoint::new(x, y), button).map_err(|_| "The mouse is not reachable")?;
    e.set_flags(CGEventFlags::empty());
    e.set_integer_value_field(EventField::MOUSE_EVENT_CLICK_STATE, clicks);
    if let Some((_, window)) = TO.get() {
        e.set_integer_value_field(EventField::MOUSE_EVENT_WINDOW_UNDER_MOUSE_POINTER, window);
        e.set_integer_value_field(EventField::MOUSE_EVENT_WINDOW_UNDER_MOUSE_POINTER_THAT_CAN_HANDLE_THIS_EVENT, window);
    }
    post(&e);
    std::thread::sleep(Duration::from_millis(12));
    Ok(())
}
fn click(how: How, x: f64, y: f64) -> Result<(), String> {
    use CGEventType::*;
    let back = pointer();
    mouse(MouseMoved, x, y, CGMouseButton::Left, 0)?;
    if how == How::Right {
        mouse(RightMouseDown, x, y, CGMouseButton::Right, 1)?;
        return mouse(RightMouseUp, x, y, CGMouseButton::Right, 1);
    }
    for n in 1..=if how == How::Double { 2 } else { 1 } {
        mouse(LeftMouseDown, x, y, CGMouseButton::Left, n)?;
        mouse(LeftMouseUp, x, y, CGMouseButton::Left, n)?;
    }
    if TO.get().is_some() {
        return Ok(()); // the pointer never moved
    }
    // the person's pointer goes back to where it was
    std::thread::sleep(Duration::from_millis(30));
    mouse(MouseMoved, back.0, back.1, CGMouseButton::Left, 0)
}
fn pointer() -> (f64, f64) {
    source().ok().and_then(|s| CGEvent::new(s).ok()).map(|e| e.location()).map(|p| (p.x, p.y)).unwrap_or((0.0, 0.0))
}

// ---------- the host ----------

pub struct Native {
    app: AppHandle,
    places: RefCell<Vec<(El, Rect)>>,
    menus: RefCell<HashMap<i32, (Instant, Vec<(String, El)>)>>,
    all: Vec<String>,
    beside: Cell<bool>,
    busy: Cell<bool>,
    /// the app that a task beside the person works in
    stay: Cell<Option<i32>>,
    /// the app in front when the last task ended: until that changes, the next one goes on in the same app
    rest: Cell<Option<i32>>,
}
/// Which of the system permissions are given: accessibility and screen pictures.
pub fn permissions() -> (bool, bool) {
    unsafe { (AXIsProcessTrusted(), CGPreflightScreenCaptureAccess()) }
}
/// Opens the system's question, or its settings page when it was answered before.
pub fn ask_permission(which: &str) {
    unsafe {
        match which {
            "screen" => drop(CGRequestScreenCaptureAccess()),
            _ => {
                let o = core_foundation::dictionary::CFDictionary::from_CFType_pairs(&[(CFString::new("AXTrustedCheckOptionPrompt"), CFBoolean::true_value())]);
                AXIsProcessTrustedWithOptions(o.as_concrete_TypeRef());
            }
        }
    }
    let page = match which { "screen" => "Privacy_ScreenCapture", "microphone" => "Privacy_Microphone", _ => "Privacy_Accessibility" };
    let _ = Command::new("/usr/bin/open").arg(format!("x-apple.systempreferences:com.apple.preference.security?{page}")).spawn();
}
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
}

/// The displays this Mac has, main one first.
pub fn displays() -> Vec<serde_json::Value> {
    let main = CGDisplay::main().id;
    let mut list: Vec<(bool, i32, i32, u32, u32, u32)> = CGDisplay::active_displays().unwrap_or_default().iter().map(|id| {
        let b = CGDisplay::new(*id).bounds();
        (*id == main, b.origin.x as i32, b.origin.y as i32, b.size.width as u32, b.size.height as u32, *id)
    }).collect();
    list.sort_by_key(|d| (!d.0, d.1, d.2));
    let main_at = list.iter().find(|d| d.0).map(|d| (d.1, d.2));
    list.iter().enumerate().map(|(i, d)| {
        let hint = match (d.0, main_at) {
            (true, _) => String::new(),
            (false, Some((mx, my))) if (d.1 - mx).abs() >= (d.2 - my).abs() => if d.1 < mx { " · left".into() } else { " · right".into() },
            (false, Some((_, my))) => if d.2 < my { " · above".into() } else { " · below".into() },
            _ => String::new(),
        };
        let label = if d.0 { format!("Main display · {}×{}", d.3, d.4) } else { format!("Display {} · {}×{}{}", i + 1, d.3, d.4, hint) };
        serde_json::json!({"id": d.5.to_string(), "label": label, "w": d.3, "h": d.4, "x": d.1, "y": d.2, "main": d.0})
    }).collect()
}
pub fn choose_display(_: &str) {}
/// A picture without Swooplet's own popup on it.
pub fn picture(part: Option<[f64; 4]>, w: u32, h: u32, good: f64) -> Result<Vec<u8>, String> {
    picture_of(CGDisplay::main().id, part, w, h, good)
}
fn picture_of(display: u32, part: Option<[f64; 4]>, w: u32, h: u32, good: f64) -> Result<Vec<u8>, String> {
    use block2::RcBlock;
    use objc2_foundation::NSError;
    use objc2_screen_capture_kit::*;
    if !permissions().1 {
        return Err("Swooplet may not see the screen yet. Allow Screen Recording in its settings".into());
    }
    let (tx, rx) = channel::<Result<Vec<u8>, String>>();
    let me = std::process::id() as i32;
    let main = display;
    let shared = RcBlock::new(move |c: *mut SCShareableContent, _: *mut NSError| {
        let Some(c) = (unsafe { c.as_ref() }) else { return drop(tx.send(Err("The screen is not reachable".into()))) };
        unsafe {
            let Some(d) = c.displays().iter().find(|d| d.displayID() == main) else { return drop(tx.send(Err("No screen found".into()))) };
            let own: Vec<_> = c.applications().iter().filter(|a| a.processID() == me).collect();
            let f = SCContentFilter::initWithDisplay_excludingApplications_exceptingWindows(SCContentFilter::alloc(), &d, &NSArray::from_retained_slice(&own), &NSArray::new());
            let o = SCStreamConfiguration::new();
            if let Some([x, y, w, h]) = part {
                o.setSourceRect(objc2_core_foundation::CGRect::new(objc2_core_foundation::CGPoint::new(x, y), objc2_core_foundation::CGSize::new(w, h)));
            }
            o.setWidth(w as usize);
            o.setHeight(h as usize);
            o.setShowsCursor(false);
            o.setScalesToFit(true);
            let tx = tx.clone();
            let done = RcBlock::new(move |i: *mut objc2_core_graphics::CGImage, _: *mut NSError| {
                let Some(i) = i.as_ref() else { return drop(tx.send(Err("The picture of the screen did not work".into()))) };
                let rep = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), i);
                let quality = NSDictionary::from_slices(&[objc2_app_kit::NSImageCompressionFactor], &[&*NSNumber::new_f64(good) as &AnyObject]);
                let data = rep.representationUsingType_properties(NSBitmapImageFileType::JPEG, &quality);
                let _ = tx.send(data.map(|d| d.to_vec()).ok_or("The picture could not be saved".into()));
            });
            SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(&f, &o, Some(&done));
        }
    });
    unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&shared) };
    rx.recv_timeout(Duration::from_secs(4)).map_err(|_| "The picture of the screen took too long".to_string())?
}
/// The chosen display as a small JPEG, for the phone. Only that one display is sent.
pub fn glance(want: &str) -> Result<Vec<u8>, String> {
    let id = want.parse::<u32>().ok().filter(|id| CGDisplay::active_displays().is_ok_and(|all| all.contains(id))).unwrap_or_else(|| CGDisplay::main().id);
    let b = CGDisplay::new(id).bounds();
    picture_of(id, None, 1440, (1440.0 * b.size.height / b.size.width.max(1.0)).round() as u32, 0.6)
}

impl Native {
    pub fn new(app: AppHandle) -> Self {
        Native { app, places: RefCell::default(), menus: RefCell::default(), all: installed(), beside: Cell::default(), busy: Cell::default(), stay: Cell::default(), rest: Cell::default() }
    }
    /// A task begins. `beside`: stay in this app and leave the person's mouse, keyboard and front app alone.
    pub fn begin(&self, beside: bool) {
        self.beside.set(beside);
        self.stay.set(self.target().map(|a| a.processIdentifier()));
        self.busy.set(beside);
    }
    pub fn end(&self) {
        if self.busy.replace(false) {
            self.rest.set(front().map(|a| a.processIdentifier()));
        }
    }
    /// The app to work in: the one in front, or the one that a task beside the person stays in.
    fn target(&self) -> Option<Retained<NSRunningApplication>> {
        let now = front();
        let same = self.beside.get() && (self.busy.get() || (self.rest.get().is_some() && self.rest.get() == now.as_ref().map(|a| a.processIdentifier())));
        match self.stay.get().filter(|_| same) {
            Some(p) => NSRunningApplication::runningApplicationWithProcessIdentifier(p).filter(|a| !a.isTerminated()),
            None => now,
        }
    }
    /// Opens an app behind the person's window and goes on in it.
    fn open_beside(&self, name: &str) -> Result<(), String> {
        let ok = Command::new("/usr/bin/open").args(["-g", "-a", name]).status().is_ok_and(|s| s.success());
        let until = Instant::now() + Duration::from_secs(if ok { 15 } else { 0 });
        while Instant::now() < until {
            let all = NSWorkspace::sharedWorkspace().runningApplications();
            if let Some(a) = all.iter().find(|a| a.localizedName().is_some_and(|n| n.to_string() == name) || a.bundleURL().and_then(|u| u.lastPathComponent()).is_some_and(|n| n.to_string() == format!("{name}.app"))) {
                self.stay.set(Some(a.processIdentifier()));
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(60));
        }
        Err(format!("{name} does not open"))
    }
    pub fn platform(&self) -> Platform {
        Platform::Mac
    }
    pub fn rect(&self, id: u64) -> Option<Rect> {
        let p = self.places.borrow();
        let (e, r) = p.get((id as usize).checked_sub(1)?)?;
        e.rect().or(Some(*r)) // it may have moved since
    }
    /// Where a menu opens: the place of "File" for "File > New".
    pub fn menu_rect(&self, path: &str) -> Option<Rect> {
        let title = path.split(" > ").next()?;
        let bar = El::app(self.target()?.processIdentifier()).el("AXMenuBar")?;
        bar.els("AXChildren").into_iter().skip(1).find(|t| t.text("AXTitle") == title)?.rect()
    }
    pub fn mouse(&self) -> (f64, f64) {
        pointer()
    }
    fn menus_of(&self, pid: i32, app: &El) -> Vec<String> {
        let mut all = self.menus.borrow_mut();
        if all.get(&pid).is_none_or(|m| m.0.elapsed() > Duration::from_secs(20)) {
            all.insert(pid, (Instant::now(), menu_items(app, Instant::now() + Duration::from_millis(400))));
        }
        all[&pid].1.iter().map(|m| m.0.clone()).collect()
    }
    pub fn screen(&self) -> Option<Screen> {
        let d = CGDisplay::main();
        let b = d.bounds();
        let scale = d.display_mode().map(|m| m.pixel_width() as f64 / m.width().max(1) as f64).unwrap_or(1.0);
        let running = NSWorkspace::sharedWorkspace().runningApplications();
        let mut apps: Vec<String> = running.iter().filter(|a| a.activationPolicy() == NSApplicationActivationPolicy::Regular).filter_map(|a| a.localizedName()).map(|n| n.to_string()).collect();
        // Add what is really installed (discovered from disk), never a fixed
        // app/site name list: closed apps can still be chosen by the model.
        for app in &self.all {
            if !apps.iter().any(|a| a == app) {
                apps.push(app.clone());
            }
        }
        let mut s = Screen { apps, all_apps: self.all.clone(), size: (b.size.width, b.size.height), scale, ..Default::default() };
        self.places.borrow_mut().clear();
        let Some(f) = self.target().filter(|_| permissions().0) else { return Some(s) };
        s.app = f.localizedName().map(|n| n.to_string()).unwrap_or_default();
        let pid = f.processIdentifier();
        let e = El::app(pid);
        e.set("AXManualAccessibility", &CFBoolean::true_value().as_CFType()); // Electron apps only show their content when asked
        s.menus = self.menus_of(pid, &e);
        if let Some(w) = window_of(&e) {
            s.title = w.text("AXTitle");
            s.edited = w.get("AXDocumentEdited").as_ref().and_then(number) == Some(1.0);
            let found = read_window(&w, Instant::now() + Duration::from_millis(700));
            s.items = found.items;
            *self.places.borrow_mut() = found.places;
        }
        Some(s)
    }
    pub fn shot(&self, part: Option<[f64; 4]>, w: u32, h: u32) -> Result<String, String> {
        picture(part, w, h, 0.9).map(|b| base64(&b))
    }
    fn element(&self, r: &Row) -> Result<(El, Rect), String> {
        let p = self.places.borrow();
        let (e, old) = (r.id as usize).checked_sub(1).and_then(|i| p.get(i)).ok_or("I lost sight of that")?;
        Ok((e.clone(), e.rect().unwrap_or(*old)))
    }
    fn spot(&self, s: &Spot) -> Result<(f64, f64), String> {
        match s {
            Spot::At(x, y) => Ok((*x, *y)),
            Spot::Row(r) => self.element(r).map(|(_, r)| r.middle()),
        }
    }
    pub fn media(&self, _action: &str) -> Result<(), String> {
        Err("Media control is not available on this Mac build yet".into())
    }
    pub fn act(&self, a: &Act) -> Result<(), String> {
        if !permissions().0 && !matches!(a, Act::Open(_)) {
            return Err("Swooplet may not control the computer yet. Allow Accessibility in its settings".into());
        }
        give_back_keyboard(&self.app);
        if self.busy.get() {
            let pid = self.stay.get().ok_or("The app I worked in is closed")?;
            TO.set(Some((pid, window_number(pid))));
        }
        let r = self.do_it(a);
        TO.set(None);
        if matches!(a, Act::Key(..) | Act::Type(..)) {
            self.menus.borrow_mut().clear(); // with something selected, other menu items can be used
        }
        r
    }
    fn do_it(&self, a: &Act) -> Result<(), String> {
        match a {
            Act::Open(name) if self.busy.get() => self.open_beside(name),
            Act::Open(name) => {
                let ok = Command::new("/usr/bin/open").args(["-a", name]).status().is_ok_and(|s| s.success());
                if ok { Ok(()) } else { Err(format!("{name} does not open")) }
            }
            Act::Menu(path) => {
                let pid = self.target().ok_or("No app is open")?.processIdentifier();
                let item = self.menus.borrow().get(&pid).and_then(|m| m.1.iter().find(|x| swooplet_brain::words::tidy(&x.0) == *path).map(|x| x.1.clone()));
                let ok = item.ok_or("That menu is gone")?.do_it("AXPress");
                self.menus.borrow_mut().remove(&pid); // its names and what is greyed out may change
                if ok { Ok(()) } else { Err("The menu did not open".into()) }
            }
            Act::Click(how, spot) => {
                if let Spot::Row(r) = spot {
                    let (e, _) = self.element(r)?;
                    let field = r.role.ends_with("field");
                    let quiet = match how {
                        How::Click if field => e.set("AXFocused", &CFBoolean::true_value().as_CFType()),
                        How::Click if r.role == "item" => e.can_set("AXSelected") && e.set("AXSelected", &CFBoolean::true_value().as_CFType()),
                        How::Click => e.can("AXPress") && e.do_it("AXPress"),
                        How::Right => e.can("AXShowMenu") && e.do_it("AXShowMenu"),
                        _ => false,
                    };
                    if quiet {
                        return Ok(());
                    }
                }
                let (x, y) = self.spot(spot)?;
                click(*how, x, y)
            }
            Act::Move(spot) => {
                let (x, y) = self.spot(spot)?;
                mouse(CGEventType::MouseMoved, x, y, CGMouseButton::Left, 0)
            }
            Act::Drag(from, to) => {
                use CGEventType::*;
                let ((ax, ay), (bx, by)) = (self.spot(from)?, self.spot(to)?);
                let l = CGMouseButton::Left;
                mouse(MouseMoved, ax, ay, l, 0)?;
                mouse(LeftMouseDown, ax, ay, l, 1)?;
                std::thread::sleep(Duration::from_millis(120));
                for i in 1..=20 {
                    let k = i as f64 / 20.0;
                    mouse(LeftMouseDragged, ax + (bx - ax) * k, ay + (by - ay) * k, l, 1)?;
                }
                std::thread::sleep(Duration::from_millis(150));
                mouse(LeftMouseUp, bx, by, l, 1)
            }
            Act::Scroll(way, by) => self.scroll(way, *by),
            Act::Type(t, soft) => {
                let field = self.target().and_then(|a| El::app(a.processIdentifier()).el("AXFocusedUIElement")).is_some_and(|e| matches!(e.text("AXRole").as_str(), "AXTextArea" | "AXTextField" | "AXComboBox"));
                type_text(t, *soft, if field { 12 } else { 1 })
            }
            Act::Key(k, n) if is_select_all(k) && !self.focused_field() => {
                // No text field verified to hold the keyboard: cmd+a
                // would select the whole page blue. Never send it;
                // collapse any selection an earlier step left behind.
                press("escape")?;
                press("right")?;
                press("left")?;
                Err("I did not select all: no text field has the keyboard, so that would have selected the whole page. Click the field first".into())
            }
            Act::Key(k, n) => {
                for _ in 0..*n {
                    press(k)?;
                }
                Ok(())
            }
            Act::Set(r, v) => self.set(r, v),
            Act::Window(w) => self.window(w),
        }
    }
    /// Is a text field verified to hold the keyboard right now? Only
    /// then may a select-all chord be sent.
    fn focused_field(&self) -> bool {
        self.target().and_then(|a| El::app(a.processIdentifier()).el("AXFocusedUIElement")).is_some_and(|e| matches!(e.text("AXRole").as_str(), "AXTextArea" | "AXTextField" | "AXComboBox" | "AXSearchField"))
    }
    fn front_window(&self) -> Result<El, String> {
        self.target().map(|f| El::app(f.processIdentifier())).and_then(|a| window_of(&a)).ok_or_else(|| "No window is open".to_string())
    }
    fn scroll(&self, way: &str, by: u32) -> Result<(), String> {
        let w = self.front_window()?;
        // scroll the biggest part of the window that scrolls
        let mut best: Option<(El, Rect)> = None;
        let mut next = vec![(w.clone(), 0)];
        let until = Instant::now() + Duration::from_millis(150);
        while let Some((e, deep)) = next.pop() {
            if e.text("AXRole") == "AXScrollArea" {
                if let Some(r) = e.rect().filter(|r| best.as_ref().is_none_or(|b| r.w * r.h > b.1.w * b.1.h)) {
                    best = Some((e.clone(), r));
                }
            }
            if deep < 14 && Instant::now() < until {
                next.extend(e.els("AXChildren").into_iter().take(30).map(|k| (k, deep + 1)));
            }
        }
        if by == 0 {
            let to = if way == "top" { 0.0 } else { 1.0 };
            if best.as_ref().and_then(|b| b.0.el("AXVerticalScrollBar")).is_some_and(|b| b.set("AXValue", &CFNumber::from(to).as_CFType())) {
                return Ok(());
            }
            return press(if way == "top" { "cmd+up" } else { "cmd+down" });
        }
        let r = best.map(|b| b.1).or_else(|| w.rect()).ok_or("Nothing to scroll here")?;
        let (x, y) = r.middle();
        let back = pointer();
        if TO.get().is_none() {
            mouse(CGEventType::MouseMoved, x, y, CGMouseButton::Left, 0)?;
        }
        let n = by as i32 * 3;
        let (dy, dx) = match way { "up" => (n, 0), "down" => (-n, 0), "left" => (0, n), _ => (0, -n) };
        for _ in 0..6 {
            let e = CGEvent::new_scroll_event(source()?, ScrollEventUnit::PIXEL, 2, dy * 4, dx * 4, 0).map_err(|_| "The mouse is not reachable")?;
            e.set_location(CGPoint::new(x, y));
            post(&e);
            std::thread::sleep(Duration::from_millis(9));
        }
        if TO.get().is_some() {
            return Ok(());
        }
        mouse(CGEventType::MouseMoved, back.0, back.1, CGMouseButton::Left, 0)
    }
    fn set(&self, r: &Row, v: &str) -> Result<(), String> {
        let (e, at) = self.element(r)?;
        match r.role {
            "checkbox" => {
                let now = e.get("AXValue").as_ref().and_then(number).is_some_and(|n| n > 0.0);
                if now == (v == "on") || e.do_it("AXPress") { Ok(()) } else { click(How::Click, at.middle().0, at.middle().1) }
            }
            "slider" => {
                let n: f64 = v.trim_end_matches('%').trim().parse().map_err(|_| format!("{v} is not a number"))?;
                let of = |k: &str| e.get(k).as_ref().and_then(number);
                let (a, b) = (of("AXMinValue").unwrap_or(0.0), of("AXMaxValue").unwrap_or(100.0));
                if e.set("AXValue", &CFNumber::from(a + (b - a) * n.clamp(0.0, 100.0) / 100.0).as_CFType()) {
                    return Ok(());
                }
                click(How::Click, at.x + at.w * n.clamp(1.0, 99.0) / 100.0, at.middle().1)
            }
            "dropdown" => {
                e.do_it("AXPress");
                let until = Instant::now() + Duration::from_millis(1500);
                while Instant::now() < until {
                    let menu = e.els("AXChildren").into_iter().find(|m| m.text("AXRole") == "AXMenu");
                    let choice = menu.map(|m| m.els("AXChildren")).unwrap_or_default().into_iter().find(|i| i.text("AXTitle").eq_ignore_ascii_case(v.trim()));
                    if let Some(c) = choice {
                        return if c.do_it("AXPress") { Ok(()) } else { Err(format!("{v} could not be chosen")) };
                    }
                    std::thread::sleep(Duration::from_millis(40));
                }
                press("escape")?;
                Err(format!("{} has no {v}", r.name))
            }
            _ => {
                // Semantically first, no keyboard at all.
                if e.can_set("AXValue") && e.set("AXValue", &CFString::new(v).as_CFType()) && e.text("AXValue") == v {
                    return Ok(());
                }
                // Cmd+A only once this very field is verified focused.
                // Setting AXFocused, or a click that landed on the page,
                // used to be enough — and the chord then selected the
                // whole page blue. Focus, verify; click, verify again;
                // if neither verifies, select nothing.
                let verified = |this: &Self| {
                    let until = Instant::now() + Duration::from_millis(400);
                    loop {
                        let focused = this.target().and_then(|a| El::app(a.processIdentifier()).el("AXFocusedUIElement"));
                        if focused.is_some_and(|f| matches!(f.text("AXRole").as_str(), "AXTextArea" | "AXTextField" | "AXComboBox" | "AXSearchField") && f.rect() == e.rect()) {
                            return true;
                        }
                        if Instant::now() >= until {
                            return false;
                        }
                        std::thread::sleep(Duration::from_millis(40));
                    }
                };
                e.set("AXFocused", &CFBoolean::true_value().as_CFType());
                if !verified(self) {
                    click(How::Click, at.middle().0, at.middle().1)?;
                    e.set("AXFocused", &CFBoolean::true_value().as_CFType());
                    if !verified(self) {
                        press("escape")?;
                        press("right")?;
                        press("left")?;
                        return Err(format!("I could not focus {}, so I selected nothing", r.name));
                    }
                }
                press("cmd+a")?;
                if v.is_empty() { press("delete") } else { type_text(v, false, 12) }
            }
        }
    }
    fn window(&self, what: &str) -> Result<(), String> {
        if what == "next" {
            return press("cmd+`");
        }
        let w = self.front_window()?;
        match what {
            "close" | "minimize" => {
                let b = w.el(if what == "close" { "AXCloseButton" } else { "AXMinimizeButton" });
                if b.is_some_and(|b| b.do_it("AXPress")) { Ok(()) } else { press(if what == "close" { "cmd+w" } else { "cmd+m" }) }
            }
            _ => {
                let Some(m) = self.app.primary_monitor().ok().flatten() else { return Err("No screen found".into()) };
                let (k, a) = (m.scale_factor(), m.work_area());
                let (x, y, wide, high) = (a.position.x as f64 / k, a.position.y as f64 / k, a.size.width as f64 / k, a.size.height as f64 / k);
                let half = if what == "full" { wide } else { (wide / 2.0).floor() };
                let left = if what == "right" { x + wide - half } else { x };
                w.set("AXPosition", &point_value(left, y));
                let sized = w.can_set("AXSize") && w.set("AXSize", &size_value(half, high));
                // a window that keeps its size, such as the calculator, goes to that side as it is
                let left = if what == "right" { x + wide - w.rect().map_or(half, |r| r.w.min(wide)) } else { left };
                let moved = w.set("AXPosition", &point_value(left, y)); // some apps move when they change size
                if sized || (moved && what != "full") { Ok(()) } else { Err("This window does not change its size".into()) }
            }
        }
    }
    /// Waits until the app in front and its window stay the same for a moment.
    pub fn settle(&self, go: &dyn Fn() -> bool) {
        if !permissions().0 {
            return std::thread::sleep(Duration::from_millis(300)); // it can't be seen
        }
        let sign = || {
            let f = self.target()?;
            let w = window_of(&El::app(f.processIdentifier()))?;
            Some((f.processIdentifier(), w.text("AXTitle"), w.els("AXChildren").len()))
        };
        let until = Instant::now() + Duration::from_millis(2500);
        std::thread::sleep(Duration::from_millis(180));
        let mut old = sign();
        while Instant::now() < until && go() {
            std::thread::sleep(Duration::from_millis(110));
            let new = sign();
            if new.is_some() && new == old {
                return;
            }
            old = new;
        }
    }
}

// ---------- only in test builds: films the screen for the demo video, into a file on this Mac ----------

#[cfg(debug_assertions)]
pub mod film {
    use block2::RcBlock;
    use core_graphics::display::CGDisplay;
    use objc2::rc::Retained;
    use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
    use objc2::{AnyThread, define_class, msg_send};
    use objc2_foundation::{NSArray, NSError, NSString, NSURL};
    use objc2_screen_capture_kit::*;
    use std::cell::RefCell;
    use std::sync::mpsc::channel;
    use std::time::Duration;

    define_class!(
        #[unsafe(super(NSObject))]
        #[name = "SwoopletFilm"]
        struct Teller;
        unsafe impl NSObjectProtocol for Teller {}
        unsafe impl SCRecordingOutputDelegate for Teller {
            #[unsafe(method(recordingOutputDidStartRecording:))]
            fn started(&self, _: &SCRecordingOutput) {
                eprintln!("film: started");
            }
            #[unsafe(method(recordingOutput:didFailWithError:))]
            fn failed(&self, _: &SCRecordingOutput, e: &NSError) {
                eprintln!("film: failed, {}", e.localizedDescription());
            }
            #[unsafe(method(recordingOutputDidFinishRecording:))]
            fn finished(&self, _: &SCRecordingOutput) {
                eprintln!("film: saved");
            }
        }
    );
    thread_local!(static NOW: RefCell<Option<(Retained<SCStream>, Retained<SCRecordingOutput>, Retained<Teller>)>> = const { RefCell::new(None) });

    /// Films the main screen and the Mac's sound, with Swooplet itself on it.
    pub fn start(file: &str) -> Result<(), String> {
        if NOW.with_borrow(|n| n.is_some()) {
            return Err("already filming".into());
        }
        let (tx, rx) = channel::<Result<Retained<SCContentFilter>, String>>();
        let main = CGDisplay::main();
        let id = main.id;
        let found = RcBlock::new(move |c: *mut SCShareableContent, _: *mut NSError| {
            let d = unsafe { c.as_ref().and_then(|c| c.displays().iter().find(|d| d.displayID() == id)) };
            let _ = tx.send(d.map(|d| unsafe { SCContentFilter::initWithDisplay_excludingWindows(SCContentFilter::alloc(), &d, &NSArray::new()) }).ok_or("no screen to film".into()));
        });
        unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&found) };
        let filter = rx.recv_timeout(Duration::from_secs(5)).map_err(|_| "the screen did not answer")??;
        let (w, h) = main.display_mode().map(|m| (m.pixel_width() as usize, m.pixel_height() as usize)).ok_or("the screen has no size")?;
        unsafe {
            let o = SCStreamConfiguration::new();
            o.setWidth(w);
            o.setHeight(h);
            o.setShowsCursor(true);
            o.setCapturesAudio(true);
            o.setExcludesCurrentProcessAudio(false);
            let stream = SCStream::initWithFilter_configuration_delegate(SCStream::alloc(), &filter, &o, None);
            let how = SCRecordingOutputConfiguration::new();
            how.setOutputURL(&NSURL::fileURLWithPath(&NSString::from_str(file)));
            let teller: Retained<Teller> = msg_send![Teller::alloc(), init];
            let out = SCRecordingOutput::initWithConfiguration_delegate(SCRecordingOutput::alloc(), &how, ProtocolObject::from_ref(&*teller));
            stream.addRecordingOutput_error(&out).map_err(|e| e.localizedDescription().to_string())?;
            let (tx, rx) = channel::<Option<String>>();
            let begun = RcBlock::new(move |e: *mut NSError| {
                let _ = tx.send(e.as_ref().map(|e| e.localizedDescription().to_string()));
            });
            stream.startCaptureWithCompletionHandler(Some(&begun));
            if let Some(e) = rx.recv_timeout(Duration::from_secs(8)).map_err(|_| "filming did not begin")? {
                return Err(e);
            }
            NOW.set(Some((stream, out, teller)));
        }
        Ok(())
    }
    pub fn stop() {
        if let Some((stream, _out, _teller)) = NOW.take() {
            let (tx, rx) = channel::<()>();
            let ended = RcBlock::new(move |_: *mut NSError| {
                let _ = tx.send(());
            });
            unsafe { stream.stopCaptureWithCompletionHandler(Some(&ended)) };
            let _ = rx.recv_timeout(Duration::from_secs(8));
            std::thread::sleep(Duration::from_millis(600)); // the file is closed a moment later
        }
    }
}
