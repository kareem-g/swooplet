//! Mac: reads apps through Accessibility, takes pictures with ScreenCaptureKit, and presses, types and scrolls.
//! Buttons are pressed through Accessibility first, so the person's mouse stays where it is.
use accessibility_sys::*;
use core_foundation::array::CFArray;
use core_foundation::base::{CFType, CFTypeRef, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::bundle::{CFBundle, CFBundleGetInfoDictionary, CFBundleGetLocalInfoDictionary};
use core_foundation::dictionary::CFDictionary;
use core_foundation::number::CFNumber;
use core_foundation::string::{CFString, CFStringRef};
use core_foundation::url::CFURL;
use core_graphics::display::CGDisplay;
use core_graphics::event::{CGEvent, CGEventFlags, CGEventTapLocation, CGEventType, CGMouseButton, EventField, ScrollEventUnit};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use core_graphics::geometry::{CGPoint, CGSize};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, ClassType, MainThreadOnly, define_class};
use objc2_app_kit::{NSApplicationActivationOptions, NSApplicationActivationPolicy, NSBitmapImageFileType, NSBitmapImageRep, NSPanel, NSRunningApplication, NSWindow, NSWindowCollectionBehavior, NSWindowStyleMask, NSWorkspace};
use objc2_foundation::{NSArray, NSDictionary, NSFileManager, NSNumber, NSSearchPathDirectory, NSSearchPathDomainMask, NSString, NSURL};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use swooplet_brain::apps::AppEntry;
use swooplet_brain::drag::{self, Hand, What};
use swooplet_brain::ears::base64;
use swooplet_brain::menus::{Entry, Walk};
use swooplet_brain::run::{Act, Rect, Spot};
use swooplet_brain::view::WindowFrame;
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
    n.setLevel(25); // above the system bar and the menu bar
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
    /// Where the pictures and names in a row are, in order.
    fn inner_rects(&self) -> Vec<Rect> {
        let mut found = vec![];
        let mut next = std::collections::VecDeque::from([(self.clone(), 0)]);
        let until = Instant::now() + Duration::from_millis(120);
        while let Some((e, deep)) = next.pop_front() {
            if found.len() > 3 || Instant::now() > until {
                break;
            }
            if deep > 0 && matches!(e.text("AXRole").as_str(), "AXImage" | "AXStaticText" | "AXTextField") {
                found.extend(e.rect());
            } else if deep < 4 {
                next.extend(e.els("AXChildren").into_iter().take(8).map(|k| (k, deep + 1)));
            }
        }
        found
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
    /// a sheet or a modal dialog, in the window or in a web page
    dialog: bool,
}
/// Reads one window from top to bottom, in the same words as in training.
fn read_window(window: &El, until: Instant) -> Found {
    let names = CFArray::from_CFTypes(&ASK.map(CFString::new));
    let view = window.rect().unwrap_or(Rect { x: 0.0, y: 0.0, w: 1e5, h: 1e5 });
    // A video that fills the screen says that it is modal. No dialog is that large.
    let b = CGDisplay::main().bounds();
    let fills = view.w >= b.size.width && view.h >= b.size.height;
    let mut f = Found { items: vec![], places: vec![], dialog: !fills && window.get("AXModal").as_ref().and_then(number) == Some(1.0) };
    walk(window, &names, &view, 0, "", false, until, &mut f);
    f
}
fn walk(e: &El, names: &CFArray<CFString>, view: &Rect, deep: u32, inside: &str, in_toolbar: bool, until: Instant, f: &mut Found) {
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
    // the green button of a window has a name that nobody says; `window` does what it does
    if matches!(sub.as_str(), "AXZoomButton" | "AXFullScreenButton") {
        return;
    }
    if role == "AXSheet" || matches!(sub.as_str(), "AXDialog" | "AXSystemDialog" | "AXApplicationDialog" | "AXApplicationAlertDialog") {
        f.dialog = true;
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
        "AXLink" => (kind, name) = (if inside == "AXHeading" { "title" } else { "link" }, named(&[2, 3, 9, 4])),
        "AXTextField" | "AXTextArea" | "AXComboBox" => {
            // A single-line text field in a window toolbar is a
            // search/address control, not a message or document composer.
            kind = if sub == "AXSecureTextField" {
                "password field"
            } else if sub == "AXSearchField" || (role == "AXTextField" && in_toolbar) {
                "search field"
            } else {
                "field"
            };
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
        "AXStaticText" => (kind, name) = ("text", named(&[4, 2, 3])),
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
    if matches!(kind, "button" | "link" | "title" | "tab" | "text" | "checkbox" | "dropdown" | "slider" | "menu item") || kind.ends_with("field") {
        return;
    }
    let simple_row = role == "AXRow" || (kind == "item" && role != "AXRow");
    let child_inside = if inside == "AXHeading" { "AXHeading" } else { role.as_str() };
    let child_toolbar = in_toolbar || role == "AXToolbar";
    for k in &kids {
        let before = f.items.len();
        walk(k, names, view, deep + 1, child_inside, child_toolbar, until, f);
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
/// The menu items of an app, as far as they were read.
#[derive(Default)]
struct Menus {
    /// when the reading began; None: not read yet
    read: Option<Instant>,
    /// the front window, by title and size, when they were read
    window: String,
    walk: Walk<El>,
}
/// Goes on with the walk through the menus, submenus as well, for as long as there is time.
fn menu_items(walk: &mut Walk<El>, until: Instant) {
    let names = CFArray::from_CFTypes(&["AXTitle", "AXEnabled", "AXChildren"].map(CFString::new));
    while Instant::now() < until {
        let Some(ask) = walk.next() else { return };
        let v = ask.node.many(&names);
        let of = |i: usize| v.get(i).and_then(Option::as_ref);
        let e = Entry {
            name: of(0).map(text).unwrap_or_default(),
            usable: of(1).and_then(number) != Some(0.0),
            // the entries are in a menu, and that is the one thing in the item
            inside: of(2).map(els).unwrap_or_default().first().map(|m| m.els("AXChildren")).unwrap_or_default(),
        };
        walk.tell(ask, e);
    }
}
// ---------- installed apps ----------

/// How often the cached app registry is refreshed in the background while the
/// person uses Swooplet. A lookup that misses refreshes at once.
const APP_REFRESH_EVERY: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, PartialEq, Eq)]
enum Plist {
    Str(String),
    Bool(bool),
    Int(i64),
    Array(Vec<Plist>),
    Dict(HashMap<String, Plist>),
    Other,
}
impl Plist {
    fn dict(&self) -> Option<&HashMap<String, Plist>> {
        match self {
            Plist::Dict(d) => Some(d),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct AppDraft {
    bundle_id: Option<String>,
    names: Vec<String>,
    description: String,
    keywords: Vec<String>,
    categories: Vec<String>,
    handles: Vec<String>,
    launch: String,
    source: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RunningAppInfo {
    pid: i32,
    name: Option<String>,
    bundle_id: Option<String>,
    path: Option<String>,
    windows: usize,
    visible: bool,
}

struct RegistryCache {
    entries: Vec<AppEntry>,
    scanned_at: Option<Instant>,
}

fn dict_str<'a>(dict: &'a HashMap<String, Plist>, key: &str) -> Option<&'a str> {
    match dict.get(key) {
        Some(Plist::Str(s)) => {
            let t = s.trim();
            (!t.is_empty()).then_some(t)
        }
        _ => None,
    }
}

fn dict_string_list(dict: &HashMap<String, Plist>, key: &str) -> Vec<String> {
    let mut out = Vec::new();
    match dict.get(key) {
        Some(Plist::Str(s)) => {
            for part in s.split(',') {
                let p = part.trim();
                if !p.is_empty() {
                    out.push(p.to_string());
                }
            }
        }
        Some(Plist::Array(items)) => {
            for item in items {
                if let Plist::Str(s) = item {
                    let p = s.trim();
                    if !p.is_empty() {
                        out.push(p.to_string());
                    }
                }
            }
        }
        _ => {}
    }
    out
}

fn dict_dicts<'a>(dict: &'a HashMap<String, Plist>, key: &str) -> Vec<&'a HashMap<String, Plist>> {
    match dict.get(key) {
        Some(Plist::Array(items)) => items.iter().filter_map(Plist::dict).collect(),
        _ => Vec::new(),
    }
}

fn push_unique_ci(list: &mut Vec<String>, value: &str) {
    let v = value.trim();
    if v.is_empty() {
        return;
    }
    if !list.iter().any(|x| x.eq_ignore_ascii_case(v)) {
        list.push(v.to_string());
    }
}

fn push_handle(list: &mut Vec<String>, value: &str) {
    let v = value.trim().trim_end_matches(':').trim().to_ascii_lowercase();
    if v.is_empty() {
        return;
    }
    if !list.iter().any(|x| x == &v) {
        list.push(v);
    }
}

fn handles_from_dict(dict: &HashMap<String, Plist>) -> Vec<String> {
    let mut out = Vec::new();
    for url_type in dict_dicts(dict, "CFBundleURLTypes") {
        for scheme in dict_string_list(url_type, "CFBundleURLSchemes") {
            push_handle(&mut out, &scheme);
        }
    }
    for doc_type in dict_dicts(dict, "CFBundleDocumentTypes") {
        for content_type in dict_string_list(doc_type, "LSItemContentTypes") {
            push_handle(&mut out, &content_type);
        }
        for mime in dict_string_list(doc_type, "CFBundleTypeMIMETypes") {
            push_handle(&mut out, &mime);
        }
    }
    for key in ["UTExportedTypeDeclarations", "UTImportedTypeDeclarations"] {
        for decl in dict_dicts(dict, key) {
            if let Some(id) = dict_str(decl, "UTTypeIdentifier") {
                push_handle(&mut out, id);
            }
        }
    }
    out
}

fn draft_from_plists(info: &Plist, localized: &Plist, launch: &str, source: String) -> AppDraft {
    let empty = HashMap::new();
    let info = info.dict().unwrap_or(&empty);
    let loc = localized.dict().unwrap_or(&empty);
    let mut names = Vec::new();
    for key in ["CFBundleDisplayName", "CFBundleName"] {
        if let Some(v) = dict_str(loc, key) {
            push_unique_ci(&mut names, v);
        }
        if let Some(v) = dict_str(info, key) {
            push_unique_ci(&mut names, v);
        }
    }
    if let Some(stem) = Path::new(launch).file_stem().and_then(|s| s.to_str()) {
        push_unique_ci(&mut names, stem);
    }
    let bundle_id = dict_str(info, "CFBundleIdentifier").map(str::to_string);
    let description = dict_str(loc, "CFBundleGetInfoString")
        .or_else(|| dict_str(info, "CFBundleGetInfoString"))
        .or_else(|| dict_str(loc, "CFBundleDescription"))
        .or_else(|| dict_str(info, "CFBundleDescription"))
        .unwrap_or("")
        .trim()
        .to_string();
    let mut keywords = Vec::new();
    for d in [loc, info] {
        for keyword in dict_string_list(d, "CFBundleKeywords") {
            push_unique_ci(&mut keywords, &keyword);
        }
    }
    let mut categories = Vec::new();
    for d in [loc, info] {
        if let Some(category) = dict_str(d, "LSApplicationCategoryType") {
            push_unique_ci(&mut categories, category);
        }
    }
    let handles = handles_from_dict(info);
    AppDraft {
        bundle_id,
        names,
        description,
        keywords,
        categories,
        handles,
        launch: normalize_path(launch),
        source,
    }
}

fn plist_from_cf_type(value: &CFType) -> Plist {
    if let Some(s) = value.downcast::<CFString>() {
        return Plist::Str(s.to_string());
    }
    if let Some(b) = value.downcast::<CFBoolean>() {
        return Plist::Bool(bool::from(b));
    }
    if let Some(n) = value.downcast::<CFNumber>() {
        return n.to_i64().map(Plist::Int).unwrap_or(Plist::Other);
    }
    if let Some(arr) = value.downcast::<CFArray<*const std::ffi::c_void>>() {
        let items = arr
            .get_all_values()
            .into_iter()
            .map(|ptr| {
                let item = unsafe { CFType::wrap_under_get_rule(ptr) };
                plist_from_cf_type(&item)
            })
            .collect();
        return Plist::Array(items);
    }
    if let Some(dict) = value.downcast::<CFDictionary<*const std::ffi::c_void, *const std::ffi::c_void>>() {
        let (keys, vals) = dict.get_keys_and_values();
        let mut out = HashMap::new();
        for (k, v) in keys.into_iter().zip(vals.into_iter()) {
            let key = unsafe { CFType::wrap_under_get_rule(k) };
            let val = unsafe { CFType::wrap_under_get_rule(v) };
            if let Some(ks) = key.downcast::<CFString>() {
                out.insert(ks.to_string(), plist_from_cf_type(&val));
            }
        }
        return Plist::Dict(out);
    }
    Plist::Other
}

fn normalize_launch_path(path: &str) -> String {
    path.trim().trim_end_matches('/').to_string()
}

fn normalize_path(s: &str) -> String {
    let mut raw = s.trim().trim_matches(|c| c == '"' || c == '\'').to_string();
    if let Some(rest) = raw.strip_prefix("file://localhost") {
        raw = rest.to_string();
    } else if let Some(rest) = raw.strip_prefix("file://") {
        raw = rest.to_string();
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME") {
            raw = format!("{}/{}", home.trim_end_matches('/'), rest);
        }
    }
    let raw = raw.trim_end_matches('/');
    if raw.is_empty() {
        return String::new();
    }
    if let Ok(canon) = std::fs::canonicalize(raw) {
        if let Some(s) = canon.to_str() {
            return s.trim_end_matches('/').to_string();
        }
    }
    raw.to_string()
}

fn normalize_path_key(s: &str) -> String {
    normalize_path(s).to_lowercase()
}

fn normalize_name(s: &str) -> String {
    s.trim()
        .trim_matches(|c| c == '"' || c == '\'')
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn looks_like_path(s: &str) -> bool {
    s.starts_with('/') || s.starts_with("~/") || s.starts_with("file://") || s.contains('/')
}

fn source_rank(source: &str) -> u8 {
    match source {
        "user" => 0,
        "other" => 1,
        "system" => 2,
        "running" => 3,
        _ => 4,
    }
}

fn primary_name(entry: &AppEntry) -> String {
    entry
        .names
        .iter()
        .map(|s| s.trim())
        .find(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| Path::new(&entry.launch).file_stem().and_then(|s| s.to_str()).map(str::to_string))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| entry.id.clone())
}

fn entry_bundle_id(entry: &AppEntry) -> Option<&str> {
    if entry.id.starts_with("path:") || entry.id.starts_with("run:") {
        return None;
    }
    let base = entry.id.split('@').next().unwrap_or(&entry.id);
    let base = base.split('#').next().unwrap_or(base);
    (!base.is_empty()).then_some(base)
}

fn stable_hash_hex(s: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{:08x}", (h ^ (h >> 32)) as u32)
}

fn draft_identity(draft: &AppDraft) -> String {
    match draft.bundle_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(id) => format!("id:{}", id.to_lowercase()),
        None => format!("path:{}", draft.launch.to_lowercase()),
    }
}

fn merge_draft(into: &mut AppDraft, from: AppDraft) {
    for n in from.names {
        push_unique_ci(&mut into.names, &n);
    }
    if into.description.is_empty() {
        into.description = from.description;
    }
    for k in from.keywords {
        push_unique_ci(&mut into.keywords, &k);
    }
    for c in from.categories {
        push_unique_ci(&mut into.categories, &c);
    }
    for h in from.handles {
        push_handle(&mut into.handles, &h);
    }
}

/// Collapse duplicate copies of the same bundle at the same path and give
/// duplicate bundle ids from different paths/sources stable unique ids:
/// normally `bundle-id`, for variants `bundle-id@source` (and `#hash` when
/// two variants share a source).
fn finalize_entries(drafts: Vec<AppDraft>) -> Vec<AppEntry> {
    let mut merged: Vec<AppDraft> = Vec::new();
    for mut draft in drafts {
        draft.launch = normalize_launch_path(&draft.launch);
        if draft.launch.is_empty() {
            continue;
        }
        let identity = draft_identity(&draft);
        let path_key = draft.launch.to_lowercase();
        if let Some(existing) = merged
            .iter_mut()
            .find(|d| draft_identity(d) == identity && d.launch.to_lowercase() == path_key)
        {
            merge_draft(existing, draft);
        } else {
            merged.push(draft);
        }
    }
    let mut groups: BTreeMap<String, Vec<AppDraft>> = BTreeMap::new();
    for draft in merged {
        groups.entry(draft_identity(&draft)).or_default().push(draft);
    }
    let mut used: HashSet<String> = HashSet::new();
    let mut entries = Vec::new();
    for (_identity, mut variants) in groups {
        variants.sort_by(|a, b| (a.source.clone(), a.launch.to_lowercase()).cmp(&(b.source.clone(), b.launch.to_lowercase())));
        let multi = variants.len() > 1;
        let mut source_counts: HashMap<String, usize> = HashMap::new();
        for v in &variants {
            *source_counts.entry(v.source.clone()).or_insert(0) += 1;
        }
        for draft in variants {
            let bundle_id = draft.bundle_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
            let mut id = match bundle_id {
                Some(bid) if !multi => bid.to_string(),
                Some(bid) => {
                    let src = if draft.source.is_empty() { "other" } else { draft.source.as_str() };
                    if source_counts.get(&draft.source).copied().unwrap_or(0) > 1 {
                        format!("{bid}@{src}#{}", stable_hash_hex(&draft.launch.to_lowercase()))
                    } else {
                        format!("{bid}@{src}")
                    }
                }
                None => format!("path:{}", draft.launch.to_lowercase()),
            };
            if !used.insert(id.to_lowercase()) {
                id = format!("{id}#{}", stable_hash_hex(&format!("{}|{}", id, draft.launch.to_lowercase())));
                let _ = used.insert(id.to_lowercase());
            }
            entries.push(AppEntry {
                id,
                names: draft.names,
                description: draft.description,
                keywords: draft.keywords,
                categories: draft.categories,
                handles: draft.handles,
                launch: draft.launch,
                source: draft.source,
                running: false,
                windows: 0,
            });
        }
    }
    entries.sort_by(|a, b| {
        (source_rank(&a.source), primary_name(a).to_lowercase(), a.id.to_lowercase(), a.launch.to_lowercase())
            .cmp(&(source_rank(&b.source), primary_name(b).to_lowercase(), b.id.to_lowercase(), b.launch.to_lowercase()))
    });
    entries
}

fn source_for_path(path: &str, home: Option<&str>) -> String {
    if path.starts_with("/System/") {
        "system".to_string()
    } else if let Some(home) = home.map(|h| h.trim_end_matches('/')).filter(|h| !h.is_empty()) {
        if path == home || path.strip_prefix(home).is_some_and(|rest| rest.starts_with('/')) {
            "user".to_string()
        } else {
            "other".to_string()
        }
    } else {
        "other".to_string()
    }
}

fn bundle_info_plist(bundle: &CFBundle) -> Option<Plist> {
    let raw = unsafe { CFBundleGetInfoDictionary(bundle.as_concrete_TypeRef()) };
    if raw.is_null() {
        return None;
    }
    let cf = unsafe { CFType::wrap_under_get_rule(raw as CFTypeRef) };
    Some(plist_from_cf_type(&cf))
}

fn bundle_id_at_path(path: &str) -> Option<String> {
    let url = CFURL::from_path(path, true)?;
    let bundle = CFBundle::new(url)?;
    let info = bundle_info_plist(&bundle)?;
    info.dict()
        .and_then(|d| dict_str(d, "CFBundleIdentifier"))
        .map(str::to_string)
}

fn load_draft(path: &str, home: Option<&str>) -> Option<AppDraft> {
    let url = CFURL::from_path(path, true)?;
    let bundle = CFBundle::new(url)?;
    let info = bundle_info_plist(&bundle)?;
    if info.dict().is_none() {
        return None;
    }
    let raw_local = unsafe { CFBundleGetLocalInfoDictionary(bundle.as_concrete_TypeRef()) };
    let localized = if raw_local.is_null() {
        Plist::Dict(HashMap::new())
    } else {
        let cf = unsafe { CFType::wrap_under_get_rule(raw_local as CFTypeRef) };
        plist_from_cf_type(&cf)
    };
    let launch = normalize_path(path);
    let source = source_for_path(&launch, home);
    Some(draft_from_plists(&info, &localized, &launch, source))
}

fn own_bundle_info() -> (Option<String>, Option<String>) {
    let bundle = CFBundle::main_bundle();
    let id = bundle_info_plist(&bundle)
        .and_then(|info| {
            info.dict()
                .and_then(|d| dict_str(d, "CFBundleIdentifier"))
                .map(str::to_string)
        });
    let path = bundle.path().map(|p| {
        let s = p.to_string_lossy().into_owned();
        normalize_path(&s)
    });
    (id, path)
}

fn is_nested_app_path(path: &str) -> bool {
    let trimmed = path.trim_end_matches('/');
    let parts: Vec<&str> = trimmed.split('/').filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        return true;
    }
    parts[..parts.len().saturating_sub(1)]
        .iter()
        .any(|p| p.to_ascii_lowercase().ends_with(".app"))
}

fn spotlight_app_paths() -> Vec<String> {
    let out = Command::new("/usr/bin/mdfind")
        .arg("kMDItemContentType == \"com.apple.application-bundle\"")
        .output();
    match out {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

fn collect_apps_under(root: &Path, depth: usize, out: &mut Vec<String>) {
    if depth > 6 {
        return;
    }
    let Ok(read) = std::fs::read_dir(root) else {
        return;
    };
    for entry in read.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_dir = path.is_dir();
        if name.to_ascii_lowercase().ends_with(".app") {
            if is_dir {
                if let Some(p) = path.to_str() {
                    out.push(p.to_string());
                }
            }
            continue;
        }
        if is_dir {
            collect_apps_under(&path, depth + 1, out);
        }
    }
}

fn application_directory_paths() -> Vec<String> {
    let fm = NSFileManager::defaultManager();
    let mut roots = Vec::new();
    for dir in [
        NSSearchPathDirectory::AllApplicationsDirectory,
        NSSearchPathDirectory::ApplicationDirectory,
        NSSearchPathDirectory::CoreServiceDirectory,
    ] {
        for domain in [
            NSSearchPathDomainMask::UserDomainMask,
            NSSearchPathDomainMask::LocalDomainMask,
            NSSearchPathDomainMask::SystemDomainMask,
        ] {
            let urls = fm.URLsForDirectory_inDomains(dir, domain);
            for url in urls.to_vec() {
                if let Some(p) = url.path() {
                    let p = p.to_string();
                    if !p.is_empty() {
                        roots.push(p);
                    }
                }
            }
        }
    }
    roots.sort();
    roots.dedup();
    let mut out = Vec::new();
    for root in roots {
        collect_apps_under(Path::new(&root), 0, &mut out);
    }
    out
}

fn discover_apps() -> Vec<AppEntry> {
    let own = own_bundle_info();
    let mut candidates = spotlight_app_paths();
    candidates.extend(application_directory_paths());
    let mut unique: BTreeMap<String, String> = BTreeMap::new();
    for raw in candidates {
        let path = normalize_path(&raw);
        if path.is_empty() || !path.to_ascii_lowercase().ends_with(".app") || is_nested_app_path(&path) {
            continue;
        }
        if !Path::new(&path).is_dir() {
            continue;
        }
        let key = std::fs::canonicalize(&path)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| path.clone());
        unique.entry(key).or_insert(path);
    }
    let home = std::env::var("HOME").ok();
    let mut drafts = Vec::new();
    for path in unique.into_values() {
        let Some(draft) = load_draft(&path, home.as_deref()) else {
            continue;
        };
        if let Some(id) = draft.bundle_id.as_deref() {
            if own.0.as_deref().is_some_and(|o| id.eq_ignore_ascii_case(o)) {
                continue;
            }
        }
        if let Some(own_path) = own.1.as_deref() {
            if normalize_path_key(own_path) == normalize_path_key(&draft.launch) {
                continue;
            }
        }
        drafts.push(draft);
    }
    finalize_entries(drafts)
}

/// Writes spoken-out numbers in digits ("five hundred and nine" is 509), with
/// the reader of written-out numbers that macOS has for many languages. None
/// with fewer than two numbers, so that "press one" stays as it was said.
pub fn digits(words: &str) -> Option<String> {
    use objc2_foundation::{NSLocale, NSNumberFormatter, NSNumberFormatterStyle, NSRange};
    thread_local!(static READERS: Vec<Retained<NSNumberFormatter>> = {
        let mut langs: Vec<String> = NSLocale::preferredLanguages().iter().take(3).map(|l| l.to_string()).collect();
        if !langs.iter().any(|l| l.starts_with("en")) {
            langs.push("en".into());
        }
        langs.iter().map(|l| {
            let f = NSNumberFormatter::new();
            f.setNumberStyle(NSNumberFormatterStyle::SpellOutStyle);
            f.setLocale(Some(&NSLocale::localeWithLocaleIdentifier(&NSString::from_str(l))));
            f.setLenient(true);
            f
        }).collect()
    });
    fn bare(w: &str) -> &str { w.trim_matches(|c: char| !c.is_alphanumeric()) }
    let read = |f: &NSNumberFormatter, part: &[&str]| -> Option<i64> {
        let last = part.len() - 1;
        // a comma or stop inside: two things, not one number
        if part[..last].iter().any(|w| bare(w).len() != w.len()) {
            return None;
        }
        let text = NSString::from_str(&part.iter().map(|w| bare(w).to_lowercase()).collect::<Vec<_>>().join(" "));
        let mut range = NSRange::new(0, text.length());
        let mut out: Option<Retained<AnyObject>> = None;
        unsafe { f.getObjectValue_forString_range_error(Some(&mut out), &text, &mut range) }.ok()?;
        let n = out?.downcast::<NSNumber>().ok()?;
        (range.length == text.length() && n.as_f64().fract() == 0.0 && n.as_i64() >= 0).then(|| n.as_i64())
    };
    let words: Vec<&str> = words.split_whitespace().collect();
    READERS.with(|all| all.iter().find_map(|f| {
        let (mut out, mut found, mut i) = (Vec::new(), 0, 0);
        while i < words.len() {
            let hit = (i + 1..=words.len().min(i + 10)).rev().find_map(|j| read(f, &words[i..j]).map(|n| (j, n)));
            match hit {
                Some((j, n)) => {
                    let end = words[j - 1];
                    out.push(format!("{n}{}", &end[end.trim_end_matches(|c: char| !c.is_alphanumeric()).len()..]));
                    (found, i) = (found + 1, j);
                }
                None => {
                    out.push(words[i].to_string());
                    i += 1;
                }
            }
        }
        (found >= 2).then(|| out.join(" "))
    }))
}

fn window_counts() -> HashMap<i32, usize> {
    use core_graphics::window::*;
    let Some(all) = copy_window_info(kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements, kCGNullWindowID) else {
        return HashMap::new();
    };
    let all: CFArray<CFDictionary<CFString, CFType>> = unsafe { CFArray::wrap_under_get_rule(all.as_concrete_TypeRef()) };
    let of = |d: &CFDictionary<CFString, CFType>, k| {
        d.find(unsafe { CFString::wrap_under_get_rule(k) })
            .and_then(|v| v.downcast::<CFNumber>())
            .and_then(|n| n.to_i64())
    };
    let mut counts = HashMap::new();
    for d in all.iter() {
        if unsafe { of(&d, kCGWindowLayer) } != Some(0) {
            continue;
        }
        if let Some(pid) = unsafe { of(&d, kCGWindowOwnerPID) } {
            *counts.entry(pid as i32).or_insert(0) += 1;
        }
    }
    counts
}

fn running_infos() -> Vec<RunningAppInfo> {
    let own = own_bundle_info();
    let counts = window_counts();
    let me = std::process::id() as i32;
    let mut out = Vec::new();
    for app in NSWorkspace::sharedWorkspace().runningApplications().to_vec() {
        let pid = app.processIdentifier();
        if pid == me || app.isTerminated() {
            continue;
        }
        let bundle_id = app
            .bundleIdentifier()
            .map(|s| s.to_string())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let path = app
            .bundleURL()
            .and_then(|u| u.path())
            .map(|p| normalize_path(&p.to_string()))
            .filter(|p| !p.is_empty());
        if let Some(id) = bundle_id.as_deref() {
            if own.0.as_deref().is_some_and(|o| id.eq_ignore_ascii_case(o)) {
                continue;
            }
        }
        if let Some(path) = path.as_deref() {
            if own.1.as_deref().is_some_and(|o| normalize_path_key(o) == normalize_path_key(path)) {
                continue;
            }
        }
        let name = app
            .localizedName()
            .map(|n| n.to_string())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let windows = counts.get(&pid).copied().unwrap_or(0);
        let visible = app.activationPolicy() == NSApplicationActivationPolicy::Regular;
        if name.is_none() && bundle_id.is_none() && path.is_none() {
            continue;
        }
        out.push(RunningAppInfo { pid, name, bundle_id, path, windows, visible });
    }
    out
}

/// `places` says which entry is at which path: looking a path up on the disk
/// for every pair of apps took longer than everything else in a step.
fn running_match_index(entries: &[AppEntry], places: &HashMap<String, usize>, running: &RunningAppInfo) -> Option<usize> {
    if let Some(i) = running.path.as_deref().and_then(|path| places.get(&normalize_path_key(path))) {
        return Some(*i);
    }
    if let Some(bid) = running.bundle_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(i) = entries
            .iter()
            .position(|e| entry_bundle_id(e).is_some_and(|b| b.eq_ignore_ascii_case(bid)))
        {
            return Some(i);
        }
    }
    None
}

fn unique_entry_id(entries: &[AppEntry], base: String) -> String {
    if !entries.iter().any(|e| e.id.eq_ignore_ascii_case(&base)) {
        return base;
    }
    let mut n = 2;
    loop {
        let candidate = format!("{base}@{n}");
        if !entries.iter().any(|e| e.id.eq_ignore_ascii_case(&candidate)) {
            return candidate;
        }
        n += 1;
    }
}

fn merge_entries(registry: &[AppEntry], running: &[RunningAppInfo]) -> Vec<AppEntry> {
    let mut entries = registry.to_vec();
    let mut places = HashMap::new();
    let mut place = |path: &str, i: usize| {
        let key = normalize_path_key(path);
        if !key.is_empty() {
            places.entry(key).or_insert(i);
        }
    };
    for (i, e) in entries.iter().enumerate() {
        place(&e.launch, i);
    }
    for r in running {
        if let Some(i) = running_match_index(&entries, &places, r) {
            entries[i].running = true;
            entries[i].windows += r.windows;
            if let Some(name) = r.name.as_deref() {
                push_unique_ci(&mut entries[i].names, name);
            }
            continue;
        }
        if !r.visible {
            continue;
        }
        let Some(name) = r.name.as_deref().filter(|n| !n.trim().is_empty()) else {
            continue;
        };
        let path = r.path.clone().unwrap_or_default();
        let raw_id = r
            .bundle_id
            .clone()
            .filter(|b| !b.trim().is_empty())
            .or_else(|| (!path.is_empty()).then(|| format!("path:{}", normalize_path_key(&path))))
            .unwrap_or_else(|| format!("run:{}", normalize_name(name)));
        let id = unique_entry_id(&entries, raw_id);
        let mut names = Vec::new();
        push_unique_ci(&mut names, name);
        let key = normalize_path_key(&path);
        if !key.is_empty() {
            places.entry(key).or_insert(entries.len());
        }
        entries.push(AppEntry {
            id,
            names,
            description: String::new(),
            keywords: Vec::new(),
            categories: Vec::new(),
            handles: Vec::new(),
            launch: path,
            source: "running".to_string(),
            running: true,
            windows: r.windows,
        });
    }
    entries.sort_by(|a, b| {
        (
            !a.running,
            source_rank(&a.source),
            primary_name(a).to_lowercase(),
            a.id.to_lowercase(),
            a.launch.to_lowercase(),
        )
            .cmp(&(
                !b.running,
                source_rank(&b.source),
                primary_name(b).to_lowercase(),
                b.id.to_lowercase(),
                b.launch.to_lowercase(),
            ))
    });
    entries
}

fn compatibility_lists(entries: &[AppEntry]) -> (Vec<String>, Vec<String>) {
    let mut apps = Vec::new();
    let mut seen = HashSet::new();
    for want_running in [true, false] {
        for entry in entries.iter().filter(|e| e.running == want_running) {
            let name = primary_name(entry);
            let key = normalize_name(&name);
            if !key.is_empty() && seen.insert(key) {
                apps.push(name);
            }
        }
    }
    let mut all_names = Vec::new();
    let mut all_seen = HashSet::new();
    for entry in entries {
        let name = primary_name(entry);
        let key = normalize_name(&name);
        if !key.is_empty() && all_seen.insert(key) {
            all_names.push(name);
        }
    }
    all_names.sort_by(|a, b| (a.to_lowercase(), a.clone()).cmp(&(b.to_lowercase(), b.clone())));
    (apps, all_names)
}

fn best_match<'a>(matches: &[&'a AppEntry]) -> Option<&'a AppEntry> {
    matches.iter().copied().min_by_key(|e| {
        (
            !e.running,
            source_rank(&e.source),
            primary_name(e).to_lowercase(),
            e.id.to_lowercase(),
            e.launch.to_lowercase(),
        )
    })
}

/// Resolve an exact stable id, bundle id, normalized launch path, or exact
/// display/localized name. Id beats path; path beats name.
fn resolve_entry<'a>(entries: &'a [AppEntry], query: &str) -> Option<&'a AppEntry> {
    let raw = query.trim().trim_matches(|c| c == '"' || c == '\'');
    if raw.is_empty() || entries.is_empty() {
        return None;
    }
    if let Some(e) = entries.iter().find(|e| e.id.eq_ignore_ascii_case(raw)) {
        return Some(e);
    }
    let by_bundle: Vec<&AppEntry> = entries
        .iter()
        .filter(|e| entry_bundle_id(e).is_some_and(|b| b.eq_ignore_ascii_case(raw)))
        .collect();
    if !by_bundle.is_empty() {
        return best_match(&by_bundle);
    }
    if looks_like_path(raw) {
        let q = normalize_path_key(raw);
        if !q.is_empty() {
            let exact: Vec<&AppEntry> = entries
                .iter()
                .filter(|e| !e.launch.trim().is_empty() && normalize_path_key(&e.launch) == q)
                .collect();
            if !exact.is_empty() {
                return best_match(&exact);
            }
            if !q.ends_with(".app") {
                let with_app = format!("{q}.app");
                let with_ext: Vec<&AppEntry> = entries
                    .iter()
                    .filter(|e| !e.launch.trim().is_empty() && normalize_path_key(&e.launch) == with_app)
                    .collect();
                if !with_ext.is_empty() {
                    return best_match(&with_ext);
                }
            }
        }
    }
    let qname = normalize_name(raw);
    if !qname.is_empty() {
        let mut keys = vec![qname.clone()];
        if let Some(base) = qname.strip_suffix(".app") {
            let base = base.trim();
            if !base.is_empty() {
                keys.push(base.to_string());
            }
        }
        let by_name: Vec<&AppEntry> = entries
            .iter()
            .filter(|e| {
                let in_names = e.names.iter().any(|n| {
                    let nn = normalize_name(n);
                    keys.iter().any(|k| k == &nn)
                });
                if in_names {
                    return true;
                }
                if let Some(stem) = Path::new(&e.launch).file_stem().and_then(|s| s.to_str()) {
                    let stem = normalize_name(stem);
                    if !stem.is_empty() && keys.iter().any(|k| k == &stem) {
                        return true;
                    }
                }
                false
            })
            .collect();
        if !by_name.is_empty() {
            return best_match(&by_name);
        }
    }
    None
}

fn direct_path_entry(query: &str) -> Option<AppEntry> {
    if !looks_like_path(query) {
        return None;
    }
    let mut path = normalize_path(query);
    if path.is_empty() {
        return None;
    }
    if !path.to_ascii_lowercase().ends_with(".app") {
        path.push_str(".app");
    }
    if !Path::new(&path).is_dir() {
        return None;
    }
    let home = std::env::var("HOME").ok();
    let draft = load_draft(&path, home.as_deref())?;
    finalize_entries(vec![draft]).into_iter().next()
}

fn lookup_in_entries(entries: &[AppEntry], bundle_id: Option<&str>, path: Option<&str>) -> Option<AppEntry> {
    if let Some(path) = path {
        let q = normalize_path_key(path);
        if !q.is_empty() {
            let matches: Vec<&AppEntry> = entries
                .iter()
                .filter(|e| !e.launch.trim().is_empty() && normalize_path_key(&e.launch) == q)
                .collect();
            if !matches.is_empty() {
                return best_match(&matches).cloned();
            }
        }
    }
    if let Some(bid) = bundle_id.map(str::trim).filter(|s| !s.is_empty()) {
        let matches: Vec<&AppEntry> = entries
            .iter()
            .filter(|e| e.id.eq_ignore_ascii_case(bid) || entry_bundle_id(e).is_some_and(|b| b.eq_ignore_ascii_case(bid)))
            .collect();
        if !matches.is_empty() {
            return best_match(&matches).cloned();
        }
    }
    None
}

fn normalize_scheme(s: &str) -> Option<String> {
    let raw = s.trim().trim_matches(|c| c == '"' || c == '\'');
    let raw = raw.split_once("://").map(|(scheme, _)| scheme).unwrap_or(raw);
    let raw = raw.trim().trim_end_matches(':');
    let mut chars = raw.chars();
    let first = chars.next()?;
    if !first.is_ascii_alphabetic() || !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')) {
        return None;
    }
    Some(raw.to_ascii_lowercase())
}

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn LSCopyDefaultHandlerForURLScheme(scheme: CFStringRef) -> CFStringRef;
}

fn launch_services_default_handler(scheme: &str) -> Option<String> {
    let key = CFString::new(scheme);
    let ptr = unsafe { LSCopyDefaultHandlerForURLScheme(key.as_concrete_TypeRef()) };
    if ptr.is_null() {
        return None;
    }
    let id = unsafe { CFString::wrap_under_create_rule(ptr) };
    let id = id.to_string();
    let id = id.trim();
    (!id.is_empty()).then(|| id.to_string())
}

fn normalize_running_path(app: &NSRunningApplication) -> Option<String> {
    app.bundleURL()
        .and_then(|u| u.path())
        .map(|p| normalize_path(&p.to_string()))
        .filter(|p| !p.is_empty())
}

fn find_running_app(bundle_id: Option<&str>, path: Option<&str>) -> Option<Retained<NSRunningApplication>> {
    let running = NSWorkspace::sharedWorkspace().runningApplications();
    let me = std::process::id() as i32;
    let path_key = path.map(normalize_path_key).filter(|p| !p.is_empty());
    let mut by_path = Vec::new();
    let mut by_id = Vec::new();
    for app in running.to_vec() {
        if app.processIdentifier() == me || app.isTerminated() {
            continue;
        }
        let app_path = normalize_running_path(&app);
        let path_hit = path_key
            .as_deref()
            .is_some_and(|want| app_path.as_deref().is_some_and(|p| normalize_path_key(p) == want));
        let id_hit = bundle_id.map(str::trim).is_some_and(|want| {
            !want.is_empty()
                && app
                    .bundleIdentifier()
                    .is_some_and(|b| b.to_string().eq_ignore_ascii_case(want))
        });
        if path_hit {
            by_path.push(app);
        } else if id_hit {
            by_id.push(app);
        }
    }
    let pick = |mut apps: Vec<Retained<NSRunningApplication>>| {
        apps.sort_by_key(|a| i32::from(a.activationPolicy() != NSApplicationActivationPolicy::Regular));
        apps.into_iter().next()
    };
    pick(by_path).or_else(|| pick(by_id))
}

/// True when opening the app needs a real launch/reopen request rather than
/// just activating an existing visible window. A process that is running with
/// zero on-screen windows (all windows closed, hidden, minimized or on another
/// Space) must receive the normal open request so it creates or restores one.
fn needs_open_request(running: bool, visible_windows: usize) -> bool {
    !running || visible_windows == 0
}

#[allow(deprecated)]
fn activate_running(app: &NSRunningApplication, display: &str) -> Result<(), String> {
    if app.isTerminated() {
        return Err(format!("{display} does not open"));
    }
    let pid = app.processIdentifier();
    // macOS often ignores the first request of an app that is not in front
    // itself, so the app is also told directly.
    let there = El::app(pid);
    for attempt in 0..2 {
        if app.isHidden() {
            let _ = app.unhide();
        }
        let _sent = app.activateWithOptions(
            NSApplicationActivationOptions::ActivateAllWindows | NSApplicationActivationOptions::ActivateIgnoringOtherApps,
        );
        there.set("AXFrontmost", &CFBoolean::true_value().as_CFType());
        let until = Instant::now() + Duration::from_millis(if attempt == 0 { 1000 } else { 1400 });
        while Instant::now() < until {
            if app.isTerminated() {
                return Err(format!("{display} does not open"));
            }
            if app.isActive()
                || NSWorkspace::sharedWorkspace()
                    .frontmostApplication()
                    .is_some_and(|f| f.processIdentifier() == pid)
                // what the system tells this thread about other apps can be old; the app itself knows
                || there.get("AXFrontmost").and_then(|v| v.downcast::<CFBoolean>()).is_some_and(bool::from)
            {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    Err(format!("{display} did not come to the front"))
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
/// Does this keyboard have the key?
pub fn knows_key(keys: &str) -> bool {
    keys.split('+').all(|k| matches!(k, "cmd" | "ctrl" | "alt" | "shift") || code(k).is_some())
}
/// Types any letters in any language, a few at a time.
/// `by`: how many letters at once. Apps without a text field only take the first letter of each piece.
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
    post(&mouse_event(kind, x, y, button, clicks)?);
    std::thread::sleep(Duration::from_millis(12));
    Ok(())
}
fn mouse_event(kind: CGEventType, x: f64, y: f64, button: CGMouseButton, clicks: i64) -> Result<CGEvent, String> {
    let e = CGEvent::new_mouse_event(source()?, kind, CGPoint::new(x, y), button).map_err(|_| "The mouse is not reachable")?;
    e.set_flags(CGEventFlags::empty());
    e.set_integer_value_field(EventField::MOUSE_EVENT_CLICK_STATE, clicks);
    if let Some((_, window)) = TO.get() {
        e.set_integer_value_field(EventField::MOUSE_EVENT_WINDOW_UNDER_MOUSE_POINTER, window);
        e.set_integer_value_field(EventField::MOUSE_EVENT_WINDOW_UNDER_MOUSE_POINTER_THAT_CAN_HANDLE_THIS_EVENT, window);
    }
    Ok(e)
}
/// The mouse during one drag. The time between the steps is kept by the clock
/// and not added to what each event takes, so the speed stays even.
struct Mouse {
    began: Instant,
    at: (f64, f64),
}
impl Hand for Mouse {
    fn until(&mut self, at: Duration) -> Duration {
        let now = self.began.elapsed();
        if now < at {
            std::thread::sleep(at - now);
        }
        self.began.elapsed().saturating_sub(at)
    }
    fn put(&mut self, what: What, x: f64, y: f64) -> Result<(), String> {
        let (kind, clicks) = match what {
            What::Move => (CGEventType::MouseMoved, 0),
            What::Press => (CGEventType::LeftMouseDown, 1),
            What::Drag => (CGEventType::LeftMouseDragged, 1),
            What::Release => (CGEventType::LeftMouseUp, 1),
        };
        let e = mouse_event(kind, x, y, CGMouseButton::Left, clicks)?;
        // Some apps follow how far the mouse went and not where it is.
        if matches!(what, What::Move | What::Drag) {
            e.set_integer_value_field(EventField::MOUSE_EVENT_DELTA_X, (x.round() - self.at.0.round()) as i64);
            e.set_integer_value_field(EventField::MOUSE_EVENT_DELTA_Y, (y.round() - self.at.1.round()) as i64);
        }
        self.at = (x, y);
        post(&e);
        Ok(())
    }
}
fn drag_from_to(from: (f64, f64), to: (f64, f64)) -> Result<(), String> {
    drag::perform(from, to, &mut Mouse { began: Instant::now(), at: pointer() })?;
    // The pointer arrives a moment after its last event. Who asks where it is
    // before that would think that the person has moved it, and stop the task.
    let until = Instant::now() + Duration::from_millis(250);
    while TO.get().is_none() && Instant::now() < until {
        let (x, y) = pointer();
        if (x - to.0).hypot(y - to.1) < 2.0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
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
    menus: RefCell<HashMap<i32, Menus>>,
    apps: Arc<Mutex<RegistryCache>>,
    scanning: Arc<AtomicBool>,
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
        let native = Native {
            app,
            places: RefCell::default(),
            menus: RefCell::default(),
            apps: Arc::new(Mutex::new(RegistryCache { entries: Vec::new(), scanned_at: None })),
            scanning: Arc::new(AtomicBool::new(false)),
            beside: Cell::default(),
            busy: Cell::default(),
            stay: Cell::default(),
            rest: Cell::default(),
        };
        native.kick_refresh();
        native
    }
    /// Rebuilds the installed-app registry now (a lookup that misses also does this).
    pub fn refresh_apps(&self) {
        let entries = discover_apps();
        if let Ok(mut cache) = self.apps.lock() {
            cache.entries = entries;
            cache.scanned_at = Some(Instant::now());
        }
    }
    fn kick_refresh(&self) {
        if self.scanning.swap(true, Ordering::AcqRel) {
            return;
        }
        let apps = Arc::clone(&self.apps);
        let scanning = Arc::clone(&self.scanning);
        std::thread::spawn(move || {
            let entries = discover_apps();
            if let Ok(mut cache) = apps.lock() {
                cache.entries = entries;
                cache.scanned_at = Some(Instant::now());
            }
            scanning.store(false, Ordering::Release);
        });
    }
    fn maybe_refresh_apps(&self) {
        let stale = self
            .apps
            .lock()
            .map(|c| c.scanned_at.is_none_or(|t| t.elapsed() >= APP_REFRESH_EVERY))
            .unwrap_or(true);
        if stale {
            self.kick_refresh();
        }
    }
    fn registry_snapshot(&self) -> Vec<AppEntry> {
        self.apps.lock().map(|c| c.entries.clone()).unwrap_or_default()
    }
    fn resolve_query(&self, query: &str) -> Option<AppEntry> {
        let registry = self.registry_snapshot();
        let running = running_infos();
        let entries = merge_entries(&registry, &running);
        resolve_entry(&entries, query).cloned()
    }
    /// What people call the app with this id.
    pub fn app_name(&self, id: &str) -> Option<String> {
        self.resolve_target(id).map(|e| primary_name(&e))
    }
    fn resolve_target(&self, query: &str) -> Option<AppEntry> {
        if let Some(entry) = self.resolve_query(query) {
            return Some(entry);
        }
        self.refresh_apps();
        if let Some(entry) = self.resolve_query(query) {
            return Some(entry);
        }
        direct_path_entry(query)
    }
    fn resolve_registered(&self, bundle_id: Option<&str>, path: Option<&str>) -> Option<AppEntry> {
        let registry = self.registry_snapshot();
        let running = running_infos();
        let entries = merge_entries(&registry, &running);
        if let Some(entry) = lookup_in_entries(&entries, bundle_id, path) {
            return Some(entry);
        }
        self.refresh_apps();
        let registry = self.registry_snapshot();
        let running = running_infos();
        let entries = merge_entries(&registry, &running);
        if let Some(entry) = lookup_in_entries(&entries, bundle_id, path) {
            return Some(entry);
        }
        if let Some(p) = path {
            if let Some(entry) = direct_path_entry(p) {
                let matches_id = bundle_id.is_none_or(|bid| {
                    entry.id.eq_ignore_ascii_case(bid)
                        || entry_bundle_id(&entry).is_some_and(|b| b.eq_ignore_ascii_case(bid))
                });
                if matches_id {
                    return Some(entry);
                }
            }
        }
        None
    }
    /// The default handler for `scheme`, as a registry id, if it is a known app.
    pub fn default_handler(&self, scheme: &str) -> Option<String> {
        let scheme = normalize_scheme(scheme)?;
        let bundle_id = launch_services_default_handler(&scheme)?;
        let registry = self.registry_snapshot();
        lookup_in_entries(&registry, Some(&bundle_id), None).map(|entry| entry.id)
    }
    /// Opens an address with the system default handler, reusing its existing instance/window.
    pub fn open_url(&self, url: &str) -> Result<(), String> {
        let url = url.trim();
        if url.is_empty() {
            return Err("No address to open".to_string());
        }
        let parsed = NSURL::URLWithString(&NSString::from_str(url));
        if !parsed.as_ref().and_then(|u| u.scheme()).is_some_and(|s| !s.to_string().trim().is_empty()) {
            return Err("That is not an address".to_string());
        }
        let ok = Command::new("/usr/bin/open").arg(url).status().is_ok_and(|s| s.success());
        if ok {
            Ok(())
        } else {
            Err("The address did not open".to_string())
        }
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
        self.open_app(name, true)
    }
    /// Opens an app, reusing and focusing an existing instance/window when one
    /// is running instead of spawning a duplicate. `beside` leaves it behind the
    /// person's front app and makes it the task's target. No profile/data-dir
    /// arguments are ever added, and the current session environment is kept.
    fn open_app(&self, name: &str, beside: bool) -> Result<(), String> {
        let entry = self.resolve_target(name).ok_or_else(|| format!("{name} does not open"))?;
        let display = primary_name(&entry);
        let bundle_id = entry_bundle_id(&entry).map(str::to_string);
        let path = (!entry.launch.trim().is_empty()).then(|| entry.launch.clone());
        if let Some(app) = find_running_app(bundle_id.as_deref(), path.as_deref()) {
            if app.isTerminated() {
                return Err(format!("{display} does not open"));
            }
            let visible = window_counts()
                .get(&app.processIdentifier())
                .copied()
                .unwrap_or(0);
            if !needs_open_request(true, visible) {
                if beside {
                    self.stay.set(Some(app.processIdentifier()));
                    return Ok(());
                }
                return activate_running(&app, &display);
            }
            if beside {
                self.stay.set(Some(app.processIdentifier()));
            }
            // Running with no visible window (for example, every window was
            // closed while the process stayed alive): send the normal open
            // request so the app creates or restores a window instead of only
            // becoming the active application with nothing on screen.
        }
        let launch_path = path.as_deref().filter(|p| Path::new(p).exists()).map(str::to_string);
        let mut cmd = Command::new("/usr/bin/open");
        if beside {
            cmd.arg("-g");
        }
        match (launch_path.as_deref(), bundle_id.as_deref()) {
            (Some(p), _) => {
                cmd.arg(p);
            }
            (None, Some(b)) => {
                cmd.arg("-b").arg(b);
            }
            _ => return Err(format!("{display} does not open")),
        }
        let ok = cmd.status().is_ok_and(|s| s.success());
        if !ok {
            return Err(format!("{display} does not open"));
        }
        let until = Instant::now() + Duration::from_secs(if beside { 15 } else { 10 });
        let mut launched = None;
        while Instant::now() < until {
            if let Some(app) = find_running_app(bundle_id.as_deref(), path.as_deref()) {
                if !app.isTerminated() {
                    launched = Some(app);
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(80));
        }
        let app = launched.ok_or_else(|| format!("{display} does not open"))?;
        if beside {
            self.stay.set(Some(app.processIdentifier()));
            return Ok(());
        }
        let pid = app.processIdentifier();
        // The open request returns as soon as LaunchServices accepts it. Wait
        // long enough for a window to actually exist (Safari may take a moment
        // to restore or create one), then explicitly bring the app to the
        // front so the person really sees it.
        let until = Instant::now() + Duration::from_secs(4);
        while Instant::now() < until {
            if app.isTerminated() || window_counts().get(&pid).copied().unwrap_or(0) > 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(80));
        }
        if app.isTerminated() {
            return Err(format!("{display} does not open"));
        }
        activate_running(&app, &display)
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
    /// The window that is worked in.
    pub fn window_rect(&self) -> Option<Rect> {
        self.front_window().ok()?.rect().filter(|r| r.w > 0.0 && r.h > 0.0)
    }
    /// Where an act lands that names no spot: what has the keyboard, the menu,
    /// the button or the window; at least the mouse, so that something is seen.
    pub fn place(&self, a: &Act) -> Option<Rect> {
        let window = self.window_rect();
        let own = || match a {
            Act::Type(..) | Act::Key(..) => El::app(self.target()?.processIdentifier()).el("AXFocusedUIElement")?.rect().and_then(|r| crate::cursor::part_in(r, window?)),
            // in full screen the menu bar is out of sight
            Act::Menu(path) if self.full_screen() != Some(true) => self.menu_rect(path),
            Act::Window(w) => match w.as_str() {
                "close" => self.front_window().ok()?.el("AXCloseButton")?.rect(),
                "minimize" => self.front_window().ok()?.el("AXMinimizeButton")?.rect(),
                _ => None,
            },
            _ => None,
        };
        let there = own().filter(|r| r.w > 0.0 && r.h > 0.0);
        // an app opens somewhere else than in the window in front
        there.or(window.filter(|_| !matches!(a, Act::Open(_)))).or_else(|| {
            let (x, y) = pointer();
            Some(Rect { x, y, w: 0.0, h: 0.0 })
        })
    }
    /// The front app's menu items. They are kept for a while, as reading them
    /// is slow, but read again when the window changes (another page, full
    /// screen), and a reading that ran out of time goes on at the next look.
    fn menus_of(&self, pid: i32, app: &El, window: &str) -> Vec<String> {
        let mut all = self.menus.borrow_mut();
        let m = all.entry(pid).or_default();
        if m.read.is_none_or(|at| at.elapsed() > Duration::from_secs(20)) || m.window != window {
            *m = Menus { window: window.to_string(), ..Menus::default() };
        }
        if m.read.is_none() {
            m.read = Some(Instant::now());
            // the first one is the Apple menu
            m.walk = Walk::new(app.el("AXMenuBar").map(|bar| bar.els("AXChildren").into_iter().skip(1).collect()).unwrap_or_default());
        }
        menu_items(&mut m.walk, Instant::now() + Duration::from_millis(400));
        m.walk.found.iter().map(|m| m.0.clone()).collect()
    }
    /// All menu items of the front app: what `screen` had no time for is read now.
    pub fn menus(&self) -> Option<Vec<String>> {
        let pid = self.target()?.processIdentifier();
        let mut all = self.menus.borrow_mut();
        let m = all.get_mut(&pid)?;
        menu_items(&mut m.walk, Instant::now() + Duration::from_millis(1500));
        Some(m.walk.found.iter().map(|m| m.0.clone()).collect())
    }
    pub fn screen(&self) -> Option<Screen> {
        let d = CGDisplay::main();
        let b = d.bounds();
        let scale = d.display_mode().map(|m| m.pixel_width() as f64 / m.width().max(1) as f64).unwrap_or(1.0);
        self.maybe_refresh_apps();
        let registry = self.registry_snapshot();
        let running = running_infos();
        let entries = merge_entries(&registry, &running);
        let (apps, all_apps) = compatibility_lists(&entries);
        let mut s = Screen { apps, all_apps, app_entries: entries, size: (b.size.width, b.size.height), scale, ..Default::default() };
        self.places.borrow_mut().clear();
        let Some(f) = self.target().filter(|_| permissions().0) else { return Some(s) };
        s.app = f.localizedName().map(|n| n.to_string()).unwrap_or_default();
        let pid = f.processIdentifier();
        let e = El::app(pid);
        e.set("AXManualAccessibility", &CFBoolean::true_value().as_CFType()); // Electron apps only show their content when asked
        let window = window_of(&e);
        let which = window.as_ref().map(|w| format!("{} {:?}", w.text("AXTitle"), w.rect().map(|r| (r.w as i64, r.h as i64)))).unwrap_or_default();
        s.menus = self.menus_of(pid, &e, &which);
        if let Some(w) = window {
            s.title = w.text("AXTitle");
            s.edited = w.get("AXDocumentEdited").as_ref().and_then(number) == Some(1.0);
            let found = read_window(&w, Instant::now() + Duration::from_millis(700));
            s.items = found.items;
            s.dialog = found.dialog;
            *self.places.borrow_mut() = found.places;
        }
        Some(s)
    }
    /// Cheap state of the front window for state-bound visual clicks: app,
    /// title, bounds in logical points and display scale, without an AX tree scan.
    pub fn window_frame(&self) -> Option<WindowFrame> {
        let d = CGDisplay::main();
        let scale = d.display_mode().map(|m| m.pixel_width() as f64 / m.width().max(1) as f64).unwrap_or(1.0);
        let f = self.target()?;
        let app = f.localizedName().map(|n| n.to_string()).unwrap_or_default();
        let pid = f.processIdentifier();
        let w = window_of(&El::app(pid))?;
        let r = w.rect()?;
        Some(WindowFrame { app, title: w.text("AXTitle"), bounds: [r.x, r.y, r.w, r.h], scale })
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
            Act::Open(name) => self.open_app(name, false),
            Act::Menu(path) => {
                let pid = self.target().ok_or("No app is open")?.processIdentifier();
                let item = self.menus.borrow().get(&pid).and_then(|m| m.walk.found.iter().find(|x| swooplet_brain::words::menu_name(&x.0) == *path).map(|x| x.1.clone()));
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
                let hold = match from {
                    Spot::Row(r) if r.role == "item" => {
                        let (e, at) = self.element(r)?;
                        drag::hold_of(at, &e.inner_rects())
                    }
                    s => self.spot(s)?,
                };
                drag_from_to(hold, self.spot(to)?)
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
    pub fn focused_field(&self) -> bool {
        self.target().and_then(|a| El::app(a.processIdentifier()).el("AXFocusedUIElement")).is_some_and(|e| matches!(e.text("AXRole").as_str(), "AXTextArea" | "AXTextField" | "AXComboBox" | "AXSearchField"))
    }
    /// The address of the web page in front, and whether it has loaded.
    pub fn page(&self) -> Option<(String, bool)> {
        let until = Instant::now() + Duration::from_millis(300);
        let mut next = std::collections::VecDeque::from([self.front_window().ok()?]);
        while let Some(e) = next.pop_front() {
            if Instant::now() > until {
                return None;
            }
            if e.text("AXRole") == "AXWebArea" {
                let address = e.get("AXURL").and_then(|u| u.downcast::<CFURL>()).map(|u| u.get_string().to_string()).unwrap_or_default();
                return Some((address, e.get("AXLoaded").as_ref().and_then(number) != Some(0.0)));
            }
            next.extend(e.els("AXChildren"));
        }
        None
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
    /// Is the window in front in full screen?
    pub fn full_screen(&self) -> Option<bool> {
        self.front_window().ok()?.get("AXFullScreen").as_ref().and_then(number).map(|n| n != 0.0)
    }
    /// Into full screen or out of it. It takes about a second to get there.
    fn set_full_screen(&self, w: &El, on: bool) -> Result<(), String> {
        let is = || w.get("AXFullScreen").as_ref().and_then(number).map(|n| n != 0.0);
        if is() == Some(on) { return Ok(()); }
        w.set("AXFullScreen", &if on { CFBoolean::true_value() } else { CFBoolean::false_value() }.as_CFType());
        let until = Instant::now() + Duration::from_millis(2500);
        while Instant::now() < until {
            std::thread::sleep(Duration::from_millis(100));
            if is() == Some(on) {
                std::thread::sleep(Duration::from_millis(700)); // it still moves
                return Ok(());
            }
        }
        Err(if on { "This window has no full screen" } else { "This window stays in full screen" }.into())
    }
    fn window(&self, what: &str) -> Result<(), String> {
        if what == "next" {
            return press("cmd+`");
        }
        let w = self.front_window()?;
        if matches!(what, "left" | "right" | "full") && self.full_screen() == Some(true) {
            self.set_full_screen(&w, false)?;
        }
        match what {
            "screen" | "unscreen" => self.set_full_screen(&w, what == "screen"),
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
                // a window that keeps its size goes to that side as it is
                let left = if what == "right" { x + wide - w.rect().map_or(half, |r| r.w.min(wide)) } else { left };
                let moved = w.set("AXPosition", &point_value(left, y)); // some apps move when they change size
                // some windows say no and do it all the same
                let wide_now = w.rect().is_some_and(|r| (r.w - half).abs() < 40.0);
                if sized || wide_now || (moved && what != "full") { Ok(()) } else { Err("This window does not change its size".into()) }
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
    use std::sync::mpsc::{Sender, channel};
    use std::sync::{Mutex, OnceLock};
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

    enum Cmd {
        Start(String, Sender<Result<(), String>>),
        Stop(Sender<()>),
    }
    static TX: OnceLock<Mutex<Sender<Cmd>>> = OnceLock::new();

    /// SCStream and its thread-local state must start and stop on one dedicated
    /// thread so the work thread can stay free for tasks while filming.
    fn worker() -> &'static Mutex<Sender<Cmd>> {
        TX.get_or_init(|| {
            let (tx, rx) = channel::<Cmd>();
            std::thread::spawn(move || {
                for cmd in rx {
                    match cmd {
                        Cmd::Start(file, reply) => {
                            let r = start_here(&file);
                            let _ = reply.send(r);
                        }
                        Cmd::Stop(reply) => {
                            stop_here();
                            let _ = reply.send(());
                        }
                    }
                }
            });
            Mutex::new(tx)
        })
    }
    /// Films the main screen and the Mac's sound, with Swooplet itself on it.
    pub fn start(file: &str) -> Result<(), String> {
        let (tx, rx) = channel();
        worker().lock().map_err(|e| e.to_string())?.send(Cmd::Start(file.to_string(), tx)).map_err(|e| e.to_string())?;
        rx.recv_timeout(Duration::from_secs(12)).map_err(|_| "the screen did not answer".to_string())?
    }
    pub fn stop() {
        let (tx, rx) = channel();
        if let Ok(w) = worker().lock() {
            let _ = w.send(Cmd::Stop(tx));
            let _ = rx.recv_timeout(Duration::from_secs(10));
        }
    }
    fn start_here(file: &str) -> Result<(), String> {
        if NOW.with_borrow(|n| n.is_some()) {
            return Err("already filming".into());
        }
        let (tx, rx) = channel::<Result<Retained<SCContentFilter>, String>>();
        let main = CGDisplay::main();
        let id = main.id;
        let found = RcBlock::new(move |c: *mut SCShareableContent, _: *mut NSError| {
            let d = unsafe { c.as_ref().and_then(|c| c.displays().iter().find(|d| d.displayID() == id)) };
            // a question from macOS itself is for the person, not for the film;
            // neither are the windows whose numbers are in SWOOPLET_NOT_FILMED
            let not: Vec<u32> = std::env::var("SWOOPLET_NOT_FILMED").unwrap_or_default().split(',').filter_map(|n| n.trim().parse().ok()).collect();
            let alerts: Vec<_> = unsafe { c.as_ref() }
                .map(|c| unsafe { c.windows() }.iter().filter(|w| not.contains(&unsafe { w.windowID() }) || unsafe { w.owningApplication().is_some_and(|a| a.bundleIdentifier().to_string() == "com.apple.UserNotificationCenter") }).collect())
                .unwrap_or_default();
            let _ = tx.send(d.map(|d| unsafe { SCContentFilter::initWithDisplay_excludingWindows(SCContentFilter::alloc(), &d, &NSArray::from_retained_slice(&alerts)) }).ok_or("no screen to film".into()));
        });
        unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&found) };
        let filter = rx.recv_timeout(Duration::from_secs(8)).map_err(|_| "the screen did not answer")??;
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
            if let Some(e) = rx.recv_timeout(Duration::from_secs(10)).map_err(|_| "filming did not begin")? {
                return Err(e);
            }
            NOW.set(Some((stream, out, teller)));
        }
        Ok(())
    }
    fn stop_here() {
        if let Some((stream, _out, _teller)) = NOW.take() {
            let (tx, rx) = channel::<()>();
            let ended = RcBlock::new(move |_: *mut NSError| {
                let _ = tx.send(());
            });
            unsafe { stream.stopCaptureWithCompletionHandler(Some(&ended)) };
            let _ = rx.recv_timeout(Duration::from_secs(8));
            std::thread::sleep(Duration::from_millis(900)); // the file is closed a moment later
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spoken_numbers_become_digits_when_there_are_two() {
        assert_eq!(digits("What is five hundred and nine times one hundred?").as_deref(), Some("What is 509 times 100?"));
        assert_eq!(digits("work out twelve times fifteen").as_deref(), Some("work out 12 times 15"));
        assert_eq!(digits("press one"), None);
        assert_eq!(digits("open the point of sale"), None);
    }


    fn s(v: &str) -> Plist {
        Plist::Str(v.to_string())
    }
    fn arr(items: Vec<Plist>) -> Plist {
        Plist::Array(items)
    }
    fn dict(entries: Vec<(&str, Plist)>) -> Plist {
        Plist::Dict(entries.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    }

    fn draft(bundle_id: &str, name: &str, launch: &str, source: &str) -> AppDraft {
        AppDraft {
            bundle_id: Some(bundle_id.to_string()),
            names: vec![name.to_string()],
            description: String::new(),
            keywords: Vec::new(),
            categories: Vec::new(),
            handles: Vec::new(),
            launch: launch.to_string(),
            source: source.to_string(),
        }
    }

    fn entry(id: &str, name: &str, launch: &str, source: &str, running: bool) -> AppEntry {
        AppEntry {
            id: id.to_string(),
            names: vec![name.to_string()],
            description: String::new(),
            keywords: Vec::new(),
            categories: Vec::new(),
            handles: Vec::new(),
            launch: launch.to_string(),
            source: source.to_string(),
            running,
            windows: 0,
        }
    }

    #[test]
    fn manifest_parses_info_plist_and_localized_names() {
        let info = dict(vec![
            ("CFBundleIdentifier", s("com.example.frobnitz")),
            ("CFBundleDisplayName", s("Frobnitz")),
            ("CFBundleName", s("Frobnitz Bundle")),
            ("CFBundleGetInfoString", s("Take quick memos")),
            ("CFBundleKeywords", arr(vec![s("writing"), s("outline"), s("Writing")])),
            ("LSApplicationCategoryType", s("public.app-category.productivity")),
            (
                "CFBundleURLTypes",
                arr(vec![dict(vec![(
                    "CFBundleURLSchemes",
                    arr(vec![s("frobnitz"), s("Frobnitz"), s("frobnitz")]),
                )])]),
            ),
            (
                "CFBundleDocumentTypes",
                arr(vec![dict(vec![
                    ("LSItemContentTypes", arr(vec![s("public.plain-text"), s("com.example.orbit-doc")])),
                    ("CFBundleTypeMIMETypes", arr(vec![s("text/plain")])),
                ])]),
            ),
            (
                "UTExportedTypeDeclarations",
                arr(vec![dict(vec![("UTTypeIdentifier", s("com.example.orbit-doc"))])]),
            ),
            (
                "UTImportedTypeDeclarations",
                arr(vec![dict(vec![("UTTypeIdentifier", s("public.rtf"))])]),
            ),
        ]);
        let localized = dict(vec![
            ("CFBundleDisplayName", s("Frobnitz Localized")),
            ("CFBundleGetInfoString", s("Localized quick memos")),
        ]);
        let d = draft_from_plists(&info, &localized, "/Applications/Frobnitz.app", "other".to_string());
        assert_eq!(d.bundle_id.as_deref(), Some("com.example.frobnitz"));
        assert_eq!(d.names[0], "Frobnitz Localized");
        assert!(d.names.iter().any(|n| n == "Frobnitz"));
        assert!(d.names.iter().any(|n| n == "Frobnitz Bundle"));
        assert_eq!(d.description, "Localized quick memos");
        assert_eq!(d.keywords, vec!["writing", "outline"]);
        assert_eq!(d.categories, vec!["public.app-category.productivity"]);
        assert_eq!(
            d.handles,
            vec!["frobnitz", "public.plain-text", "com.example.orbit-doc", "text/plain", "public.rtf"]
        );
    }

    #[test]
    fn manifest_falls_back_to_bundle_stem_and_string_keywords() {
        let d = draft_from_plists(&Plist::Other, &Plist::Other, "/Applications/Blarglepad.app", "other".to_string());
        assert_eq!(d.names, vec!["Blarglepad"]);
        assert!(d.bundle_id.is_none());
        assert!(d.handles.is_empty());
        let info = dict(vec![("CFBundleKeywords", s("alpha, beta, Alpha"))]);
        let d = draft_from_plists(&info, &Plist::Other, "/Applications/Blarglepad.app", "other".to_string());
        assert_eq!(d.keywords, vec!["alpha", "beta"]);
    }

    #[test]
    fn dedupe_by_bundle_id_keeps_variants_separate() {
        let one = finalize_entries(vec![
            draft("com.example.frobnitz", "Frobnitz", "/Applications/Frobnitz.app", "other"),
            draft("com.example.frobnitz", "Frobnitz Alt", "/Applications/Frobnitz.app/", "other"),
        ]);
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].id, "com.example.frobnitz");
        assert_eq!(one[0].names, vec!["Frobnitz", "Frobnitz Alt"]);

        let variants = finalize_entries(vec![
            draft("com.example.frobnitz", "Frobnitz", "/Applications/Frobnitz.app", "other"),
            draft("com.example.frobnitz", "Frobnitz", "/Users/tester/Applications/Frobnitz.app", "user"),
            draft("com.example.frobnitz", "Frobnitz", "/System/Applications/Frobnitz.app", "system"),
        ]);
        assert_eq!(variants.len(), 3);
        let ids: HashSet<&str> = variants.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(
            ids,
            HashSet::from([
                "com.example.frobnitz@other",
                "com.example.frobnitz@user",
                "com.example.frobnitz@system",
            ])
        );
        assert!(variants.iter().all(|e| e.names == vec!["Frobnitz"]));

        let same_source = finalize_entries(vec![
            draft("com.example.zorp", "Zorp", "/Applications/Zorp.app", "other"),
            draft("com.example.zorp", "Zorp", "/Volumes/Kit/Zorp.app", "other"),
        ]);
        assert_eq!(same_source.len(), 2);
        assert!(same_source.iter().all(|e| e.id.starts_with("com.example.zorp@other#")));
        assert_ne!(same_source[0].id, same_source[1].id);
    }

    #[test]
    fn running_app_without_visible_windows_needs_open_request() {
        assert!(needs_open_request(false, 0));
        assert!(needs_open_request(true, 0));
        assert!(!needs_open_request(true, 1));
        assert!(!needs_open_request(true, 3));
    }

    #[test]
    fn resolution_prefers_id_then_path_then_name_and_normalizes() {
        let entries = vec![
            entry("com.example.frobnitz", "Frobnitz", "/Applications/Frobnitz.app", "other", false),
            entry("com.example.lumenpad", "Blarglepad", "/System/Applications/Blarglepad.app", "system", false),
            entry(
                "com.example.quillboard",
                "com.example.frobnitz",
                "/Applications/Zorbletool.app",
                "other",
                false,
            ),
        ];
        assert_eq!(resolve_entry(&entries, "com.example.frobnitz").unwrap().id, "com.example.frobnitz");
        assert_eq!(resolve_entry(&entries, "  frobnitz  ").unwrap().id, "com.example.frobnitz");
        assert_eq!(resolve_entry(&entries, "Frobnitz.app").unwrap().id, "com.example.frobnitz");
        assert_eq!(
            resolve_entry(&entries, "/Applications/Frobnitz.app/").unwrap().id,
            "com.example.frobnitz"
        );
        assert_eq!(
            resolve_entry(&entries, "file:///Applications/Frobnitz.app").unwrap().id,
            "com.example.frobnitz"
        );
        assert_eq!(resolve_entry(&entries, "BLARGLEPAD").unwrap().id, "com.example.lumenpad");
        assert_eq!(resolve_entry(&entries, "com.example.lumenpad").unwrap().id, "com.example.lumenpad");
        assert!(resolve_entry(&entries, "missing app").is_none());

        let path_beats_name = vec![
            entry("com.example.path", "Path Holder", "/Applications/Frobnitz.app", "other", false),
            entry(
                "com.example.name",
                "/Applications/Frobnitz.app",
                "/Applications/Blarglepad.app",
                "other",
                false,
            ),
        ];
        assert_eq!(
            resolve_entry(&path_beats_name, "/Applications/Frobnitz.app").unwrap().id,
            "com.example.path"
        );
    }

    #[test]
    fn variant_ids_resolve_to_exact_then_running_variant() {
        let variants = vec![
            entry("com.example.zorp@other", "Zorp", "/Applications/Zorp.app", "other", false),
            entry("com.example.zorp@user", "Zorp", "/Users/tester/Applications/Zorp.app", "user", true),
        ];
        assert_eq!(resolve_entry(&variants, "com.example.zorp@other").unwrap().id, "com.example.zorp@other");
        assert_eq!(resolve_entry(&variants, "com.example.zorp").unwrap().id, "com.example.zorp@user");
    }

    #[test]
    fn scheme_and_source_and_nesting_normalization() {
        assert_eq!(normalize_scheme(" HTTPS://example.test/path ").as_deref(), Some("https"));
        assert_eq!(normalize_scheme("mailto:").as_deref(), Some("mailto"));
        assert_eq!(normalize_scheme("web+orbit").as_deref(), Some("web+orbit"));
        assert!(normalize_scheme("not a scheme").is_none());
        assert!(normalize_scheme("").is_none());

        assert_eq!(source_for_path("/System/Applications/Blarglepad.app", Some("/Users/tester")), "system");
        assert_eq!(source_for_path("/Users/tester/Applications/Frobnitz.app", Some("/Users/tester")), "user");
        assert_eq!(source_for_path("/Applications/Frobnitz.app", Some("/Users/tester")), "other");
        assert_eq!(source_for_path("/opt/Desk.app", None), "other");

        assert_eq!(normalize_path("/Applications/Frobnitz.app/"), "/Applications/Frobnitz.app");
        assert_eq!(normalize_path("file:///Applications/Frobnitz.app"), "/Applications/Frobnitz.app");
        assert!(!is_nested_app_path("/Applications/Frobnitz.app"));
        assert!(is_nested_app_path("/Applications/Frobnitz.app/Contents/Library/Helper.app"));
    }

    #[test]
    fn running_apps_mark_entries_count_windows_and_add_visible_missing_apps() {
        let registry = vec![
            entry("com.example.frobnitz", "Frobnitz", "/Applications/Frobnitz.app", "other", false),
            entry("com.example.lumenpad", "Blarglepad", "/System/Applications/Blarglepad.app", "system", false),
        ];
        let running = vec![
            RunningAppInfo {
                pid: 100,
                name: Some("Frobnitz Localized".into()),
                bundle_id: Some("com.example.frobnitz".into()),
                path: Some("/Applications/Frobnitz.app".into()),
                windows: 2,
                visible: true,
            },
            RunningAppInfo {
                pid: 101,
                name: Some("Quuxdraft".into()),
                bundle_id: Some("com.example.tidaldraft".into()),
                path: Some("/Volumes/Kit/Quuxdraft.app".into()),
                windows: 1,
                visible: true,
            },
            RunningAppInfo {
                pid: 102,
                name: Some("Quiet Fixture".into()),
                bundle_id: None,
                path: None,
                windows: 0,
                visible: false,
            },
        ];
        let merged = merge_entries(&registry, &running);
        assert_eq!(merged.len(), 3);
        let orbit = merged.iter().find(|e| e.id == "com.example.frobnitz").unwrap();
        assert!(orbit.running);
        assert_eq!(orbit.windows, 2);
        assert!(orbit.names.iter().any(|n| n == "Frobnitz Localized"));
        assert!(!merged.iter().find(|e| e.id == "com.example.lumenpad").unwrap().running);
        let tidal = merged.iter().find(|e| e.id == "com.example.tidaldraft").unwrap();
        assert!(tidal.running);
        assert_eq!(tidal.windows, 1);
        assert_eq!(tidal.source, "running");
        assert!(merged.iter().all(|e| e.names != vec!["Quiet Fixture"]));
        assert_eq!(
            resolve_entry(&merged, "frobnitz localized").unwrap().id,
            "com.example.frobnitz"
        );
        let (apps, all_apps) = compatibility_lists(&merged);
        assert_eq!(apps[0], "Frobnitz");
        assert!(apps.iter().any(|n| n == "Quuxdraft"));
        assert!(all_apps.contains(&"Frobnitz".to_string()));
        assert!(all_apps.contains(&"Blarglepad".to_string()));
    }
}
